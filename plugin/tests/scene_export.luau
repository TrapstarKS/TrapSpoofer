--!nocheck
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local roblox = require("@lune/roblox")
local serde = require("@lune/serde")

local chunks = {}
local values = {}
local writes = 0
local sourceReads = 0
local nextGuid = 0
local schemaHook: (() -> ())? = nil
local listeners = {}

local function signal(): any
	local signalListeners = {}
	return {
		Connect = function(_self: any, callback: () -> ()): any
			local connection = { active = true, callback = callback }
			connection.Disconnect = function(): ()
				connection.active = false
			end
			table.insert(signalListeners, connection)
			table.insert(listeners, connection)
			return connection
		end,
		Fire = function(): ()
			for _, connection in ipairs(signalListeners) do
				if connection.active then
					connection.callback()
				end
			end
		end,
	}
end
local schema = {
	MeshPart = {
		"CFrame",
		"Size",
		"MeshId",
		"MeshContent",
		"TextureID",
		"TextureContent",
		"Source",
		"LinkedPart",
	},
	SurfaceAppearance = { "ColorMap", "ColorMapContent", "NormalMapContent", "RoughnessMapContent" },
	Sky = { "SkyboxBk", "SunAngularSize", "CelestialBodiesShown" },
	Lighting = { "Brightness", "Ambient", "ClockTime" },
	MaterialVariant = { "ColorMapContent", "StudsPerTile" },
}
local ancestry = {
	MeshPart = { "BasePart", "PVInstance" },
	Part = { "BasePart", "PVInstance" },
	UnionOperation = { "PartOperation", "BasePart", "PVInstance" },
	Terrain = { "BasePart", "PVInstance" },
	Model = { "PVInstance" },
	Script = { "LuaSourceContainer" },
}

local function object(className: string, name: string, parent: any, properties: any?): any
	local children = {}
	local data = properties or {}
	data.ClassName = className
	data.Name = name
	data.Parent = parent
	data.CFrame = data.CFrame or roblox.CFrame.identity
	data.Size = data.Size or roblox.Vector3.new(4, 5, 6)
	data.Shape = data.Shape or { Name = "Block" }
	for _, eventName in ipairs({
		"Changed",
		"AttributeChanged",
		"DescendantAdded",
		"DescendantRemoving",
	}) do
		data[eventName] = signal()
	end
	data.GetChildren = function(): any
		return children
	end
	data.GetFullName = function(): string
		return if parent and parent.ClassName ~= "DataModel"
			then parent:GetFullName() .. "." .. name
			else name
	end
	data.IsA = function(_self: any, wanted: string): boolean
		return className == wanted or table.find(ancestry[className] or {}, wanted) ~= nil
	end
	data.GetAttributes = function(): any
		return { Description = "keep", Offset = roblox.Vector3.new(2, 3, 4) }
	end
	data.GetPivot = function(): any
		return data.CFrame
	end
	local instance = setmetatable({}, {
		__index = function(_self: any, key: string): any
			if data.invalidProperties and data.invalidProperties[key] then
				error("Unavailable property: " .. key)
			end
			if key == "Source" then
				sourceReads += 1
				error("Source must never be read")
			end
			return data[key]
		end,
		__newindex = function(): ()
			writes += 1
			error("Read-only export must never mutate an instance")
		end,
	})
	values[instance] = { children = children, data = data }
	if parent then
		table.insert(values[parent].children, instance)
	end
	return instance
end

local game = object("DataModel", "game", nil, { PlaceId = 42 })
local workspace = object("Workspace", "Workspace", game)
local lighting = object("Lighting", "Lighting", game, { Brightness = 3, ClockTime = 9 })
local materials = object("MaterialService", "MaterialService", game)
values[game].data.GetService = function(_self: any, name: string): any
	return if name == "Lighting" then lighting else materials
end

local transform = roblox.CFrame.new(3, 4, 5) * roblox.CFrame.Angles(0.3, 0.7, 0.2)
local first = object("Model", "Duplicate", workspace)
local second = object("Model", "Duplicate", workspace)
local mesh = object("MeshPart", "Mesh", second, {
	CFrame = transform,
	Size = roblox.Vector3.new(2, 7, 11),
	MeshId = "rbxassetid://12345",
	MeshContent = { kind = "Content", Uri = "rbxassetid://12345" },
	TextureContent = { kind = "Content", Uri = "rbxassetid://67890" },
})
values[mesh].data.LinkedPart = first
object("SurfaceAppearance", "Surface", mesh, {
	ColorMap = "rbxassetid://90001",
	ColorMapContent = { kind = "Content", Uri = "rbxassetid://90001" },
	NormalMapContent = { kind = "Content", Uri = "rbxassetid://90002" },
	RoughnessMapContent = { kind = "Content", Uri = "rbxassetid://90003" },
})
object("Script", "DoNotRead", mesh)
object("Sky", "Sky", lighting, {
	SkyboxBk = "rbxassetid://90004",
	SunAngularSize = 12,
	CelestialBodiesShown = true,
})
local customPlastic = object("MaterialVariant", "CustomPlastic", materials, {
	ColorMapContent = { kind = "Content", Uri = "rbxassetid://90005" },
	StudsPerTile = 4,
})
local materialSetCalls = 0
values[materials].data.GetBaseMaterialOverride = function(_self: any, material: any): string
	if material.Name == "Unsupported" then
		error("Unsupported base material")
	end
	return if material.Name == "Plastic" then "CustomPlastic" else ""
end
values[materials].data.GetMaterialVariant = function(_self: any, material: any, name: string): any
	assert(material.Name == "Plastic" and name == "CustomPlastic")
	return customPlastic
end
values[materials].data.SetBaseMaterialOverride = function(): ()
	materialSetCalls += 1
end
local terrain = object("Terrain", "Terrain", workspace)
local union = object("UnionOperation", "Union", workspace)

local source = fs.readFile("plugin/src/state/registry.luau")
	.. "\n"
	.. fs.readFile("plugin/src/scene/export.luau")
	.. [[
return { resolve = resolveSceneRoot, capture = captureScene, record = captureSceneRecord, serialize = serializeSceneValue, register = registerObject, start = startSceneExport, cancel = cancelSceneExport }
]]
local api = luau.load(source, {
	debugName = "include-expanded scene export",
	environment = {
		game = game,
		workspace = workspace,
		BASE_URL = "http://local-test",
		STUDIO_SESSION_ID = "test-session",
		Enum = {
			Material = {
				GetEnumItems = function(): any
					return { { Name = "Plastic" }, { Name = "Metal" }, { Name = "Unsupported" } }
				end,
			},
		},
		typeof = function(value: any): string
			if values[value] then
				return "Instance"
			end
			return if type(value) == "table" and value.kind == "Content"
				then "Content"
				else typeof(value)
		end,
		HttpService = {
			GenerateGUID = function(): string
				nextGuid += 1
				return tostring(nextGuid)
			end,
			JSONEncode = function(_self: any, value: any): string
				return serde.encode("json", value)
			end,
		},
		CollectionService = {
			GetTags = function(): any
				return { "test" }
			end,
		},
		postJson = function(endpoint: string, payload: any): (boolean, any)
			if endpoint == "/scene-properties" then
				if schemaHook then
					schemaHook()
				end
				return true, { properties = schema, source = "test-api" }
			end
			table.insert(chunks, payload)
			return true, { success = true }
		end,
		task = {
			wait = function(): () end,
			spawn = function(callback: any): ()
				callback()
			end,
		},
	},
})()

assert(not pcall(api.resolve, { path = "Workspace.Duplicate" }), "Bare duplicate paths must fail")
assert(api.resolve({ path = "Workspace.Duplicate", className = "Model", ordinal = 2 }) == second)
assert(api.resolve({ id = api.register(first) }) == first)
local state = {
	id = "test-export",
	baseUrl = "http://local-test",
	sequence = 0,
	rootIds = {},
	metadata = {},
	phase = "indexing",
	captured = 0,
	total = 0,
}
api.capture(state, {
	roots = { { path = "Workspace.Duplicate", ordinal = 2 } },
	includeLighting = true,
	includeMaterialVariants = true,
})
assert(#chunks > 0 and chunks[#chunks].done)
local records = {}
for _, chunk in ipairs(chunks) do
	for _, record in ipairs(chunk.records) do
		records[record.className] = record
	end
end
local capturedMesh = records.MeshPart
assert(capturedMesh and #capturedMesh.worldCFrame == 12)
assert(capturedMesh.size[1] == 2 and capturedMesh.size[2] == 7 and capturedMesh.size[3] == 11)
local expected = { transform:GetComponents() }
for index, component in ipairs(expected) do
	assert(math.abs(capturedMesh.worldCFrame[index] - component) < 0.00001)
end
assert(capturedMesh.properties.MeshContent.uri == "rbxassetid://12345")
assert(capturedMesh.properties.LinkedPart.external)
assert(api.resolve({ id = capturedMesh.instanceId }) == mesh)
local externalFirst = object("Attachment", "SameName", first)
local externalSecond = object("Attachment", "SameName", first)
local firstReference = api.serialize(externalFirst, {})
local secondReference = api.serialize(externalSecond, {})
assert(firstReference.external and secondReference.external)
assert(firstReference.path == secondReference.path)
assert(firstReference.id ~= secondReference.id)
assert(string.sub(firstReference.id, 1, 9) == "external:")
assert(api.serialize(externalFirst, {}).id == firstReference.id)
assert(records.SurfaceAppearance.parentId == capturedMesh.id)
assert(records.SurfaceAppearance.properties.NormalMapContent.assetId == "90002")
assert(records.Sky.properties.SunAngularSize == 12 and records.Sky.properties.CelestialBodiesShown)
assert(records.Sky.assetReferences[1].assetId == "90004")
assert(records.MaterialVariant.properties.StudsPerTile == 4)
local override = records.MaterialService.properties.BaseMaterialOverrides.Plastic
assert(override.variantName == "CustomPlastic")
assert(override.variantRef.id == records.MaterialVariant.id and not override.variantRef.external)
assert(#records.MaterialService.unreadableProperties == 0)
assert(
	table.find(
		records.MaterialService.unavailableOptionalProperties,
		"BaseMaterialOverrides.Unsupported"
	)
)
assert(materialSetCalls == 0)
local materialLookup = values[materials].data.GetMaterialVariant
values[materials].data.GetMaterialVariant = function(): any
	return nil
end
assert(
	table.find(
		api.record(materials, { [materials] = "materials" }, {}).unreadableProperties,
		"BaseMaterialOverrides.Plastic.variantRef"
	)
)
values[materials].data.GetMaterialVariant = materialLookup
assert(records.Script == nil and sourceReads == 0 and writes == 0)
assert(state.metadata.consistent)
for _, connection in ipairs(listeners) do
	assert(not connection.active, "Capture listeners must disconnect after completion")
end
assert(api.serialize({ kind = "Content", Uri = "" }, {}).none)
assert(not api.serialize({ kind = "Content", Uri = "" }, {}).unsupported)
for _, fixture in ipairs({
	{ value = math.huge, marker = "positiveInfinity" },
	{ value = -math.huge, marker = "negativeInfinity" },
	{ value = 0 / 0, marker = "nan" },
}) do
	local encoded = api.serialize(fixture.value, {})
	assert(encoded.type == "number" and encoded.nonFinite == fixture.marker)
	assert(not encoded.unsupported)
	assert(type(serde.encode("json", encoded)) == "string")
end
local optionalAppearance = object("SurfaceAppearance", "Optional", nil, {
	invalidProperties = { MetalnessMapContent = true },
})
local optionalRecord = api.record(optionalAppearance, { [optionalAppearance] = "optional" }, {})
assert(#optionalRecord.unreadableProperties == 0)
assert(table.find(optionalRecord.unavailableOptionalProperties, "MetalnessMapContent"))
local unavailableLighting = object("Lighting", "Lighting", nil, {
	invalidProperties = { Brightness = true },
})
assert(
	table.find(
		api.record(unavailableLighting, { [unavailableLighting] = "light" }, {}).unreadableProperties,
		"Brightness"
	)
)
local noMesh =
	object("MeshPart", "ObjectOnlyMesh", nil, { MeshContent = { kind = "Content", Object = mesh } })
assert(api.record(noMesh, { [noMesh] = "no-mesh" }, {}).geometry.status == "unsupported")
assert(api.record(terrain, { [terrain] = "terrain" }, {}).geometry.status == "unsupported")
assert(api.record(union, { [union] = "union" }, {}).geometry.status == "unsupported")
local cancelled = { cancelled = true, rootIds = {}, metadata = {}, sequence = 0 }
local before = #chunks
api.capture(cancelled, { roots = { { path = "Workspace.Duplicate", ordinal = 2 } } })
assert(#chunks == before, "Cancelled captures must not emit more chunks")
for _, eventName in ipairs({
	"Changed",
	"AttributeChanged",
	"DescendantAdded",
	"DescendantRemoving",
}) do
	chunks = {}
	schemaHook = function(): ()
		(if string.sub(eventName, 1, 10) == "Descendant" then second else mesh)[eventName]:Fire()
	end
	api.start({
		sessionId = "test-session",
		exportId = "changed-" .. eventName,
		roots = { { path = "Workspace.Duplicate", ordinal = 2 } },
	})
	assert(#chunks > 0 and chunks[#chunks].done)
	assert(string.find(chunks[#chunks].error, "SCENE_CHANGED"))
	assert(chunks[#chunks].metadata.consistent == false)
	for _, connection in ipairs(listeners) do
		assert(not connection.active, "Failed capture listeners must disconnect")
	end
end
print("PASS read-only scene capture, selectors, CFrame, nonuniform size, PBR, Sky and cancellation")
