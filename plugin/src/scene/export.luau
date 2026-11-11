local SCENE_MAX_INSTANCES = 250000
local SCENE_CHUNK_BYTES = 600000
local SCENE_RECORD_BYTES = 128000
local sceneExportRunning = false
local activeSceneExport: any = nil

local function scenePath(instance: Instance): string
	local ok, path = pcall(function()
		return instance:GetFullName()
	end)
	return if ok then path else "<unavailable>"
end

local function sceneAssetId(uri: string): string?
	return string.match(uri, "^rbxassetid://(%d+)")
		or string.match(uri, "[?&]id=(%d+)")
		or string.match(uri, "^%s*(%d+)%s*$")
end

local function serializeSceneValue(value: any, ids: { [Instance]: string }): any
	local kind = typeof(value)
	if kind == "nil" or kind == "boolean" then
		return value
	elseif kind == "string" then
		if #value > 16384 then
			return { type = kind, unsupported = true, reason = "value exceeds 16 KiB" }
		end
		return value
	elseif kind == "number" then
		if value ~= value or math.abs(value) == math.huge then
			return {
				type = kind,
				nonFinite = if value ~= value
					then "nan"
					elseif value > 0 then "positiveInfinity"
					else "negativeInfinity",
			}
		end
		return value
	elseif kind == "CFrame" then
		return { type = kind, components = { value:GetComponents() } }
	elseif kind == "Vector3" or kind == "Vector3int16" then
		return { type = kind, components = { value.X, value.Y, value.Z } }
	elseif kind == "Vector2" or kind == "Vector2int16" then
		return { type = kind, components = { value.X, value.Y } }
	elseif kind == "Color3" then
		return { type = kind, components = { value.R, value.G, value.B } }
	elseif kind == "EnumItem" then
		return {
			type = kind,
			enumType = tostring(value.EnumType),
			name = value.Name,
			value = value.Value,
		}
	elseif kind == "BrickColor" then
		return {
			type = kind,
			number = value.Number,
			name = value.Name,
			color = serializeSceneValue(value.Color, ids),
		}
	elseif kind == "Content" then
		local sourceOk, sourceType = pcall(function()
			return value.SourceType.Name
		end)
		local uriOk, uri = pcall(function()
			return value.Uri
		end)
		local content = { type = kind, uri = if uriOk and type(uri) == "string" then uri else nil }
		if content.uri and content.uri ~= "" then
			content.assetId = sceneAssetId(content.uri)
		else
			local objectOk, object = pcall(function()
				return value.Object
			end)
			content.object = if objectOk and object then serializeSceneValue(object, ids) else nil
			content.none = (sourceOk and sourceType == "None")
				or (uriOk and uri == "" and content.object == nil)
			content.unsupported = not content.none
			content.reason = if content.unsupported
				then "Content has no portable asset URI; object content needs materialization"
				else nil
		end
		return content
	elseif kind == "Instance" then
		return {
			type = kind,
			id = ids[value] or ("external:" .. registerObject(value)),
			external = ids[value] == nil,
			path = scenePath(value),
			className = value.ClassName,
		}
	elseif kind == "NumberRange" then
		return { type = kind, min = value.Min, max = value.Max }
	elseif kind == "NumberSequence" or kind == "ColorSequence" then
		local keypoints = {}
		for _, keypoint in ipairs(value.Keypoints) do
			table.insert(keypoints, {
				time = keypoint.Time,
				value = if kind == "ColorSequence"
					then serializeSceneValue(keypoint.Value, ids)
					else keypoint.Value,
				envelope = if kind == "NumberSequence" then keypoint.Envelope else nil,
			})
		end
		return { type = kind, keypoints = keypoints }
	elseif kind == "UDim" then
		return { type = kind, scale = value.Scale, offset = value.Offset }
	elseif kind == "UDim2" then
		return {
			type = kind,
			x = serializeSceneValue(value.X, ids),
			y = serializeSceneValue(value.Y, ids),
		}
	elseif kind == "Rect" then
		return {
			type = kind,
			min = serializeSceneValue(value.Min, ids),
			max = serializeSceneValue(value.Max, ids),
		}
	elseif kind == "PhysicalProperties" then
		return {
			type = kind,
			density = value.Density,
			friction = value.Friction,
			elasticity = value.Elasticity,
			frictionWeight = value.FrictionWeight,
			elasticityWeight = value.ElasticityWeight,
		}
	elseif kind == "Font" then
		return {
			type = kind,
			family = value.Family,
			weight = serializeSceneValue(value.Weight, ids),
			style = serializeSceneValue(value.Style, ids),
		}
	elseif kind == "Ray" then
		return {
			type = kind,
			origin = serializeSceneValue(value.Origin, ids),
			direction = serializeSceneValue(value.Direction, ids),
		}
	elseif kind == "DateTime" then
		return { type = kind, unixTimestampMillis = value.UnixTimestampMillis }
	elseif kind == "Faces" or kind == "Axes" then
		local components = {}
		for _, key in ipairs({ "Top", "Bottom", "Left", "Right", "Front", "Back", "X", "Y", "Z" }) do
			local ok, enabled = pcall(function()
				return value[key]
			end)
			if ok then
				components[key] = enabled
			end
		end
		return { type = kind, components = components }
	end
	return { type = kind, unsupported = true, reason = "value type has no portable serializer" }
end

local function resolveSceneRoot(selector: any): Instance
	if selector.id then
		local instance = getRegisteredObject(selector.id)
		if not instance then
			error("Unknown or stale root instance ID: " .. selector.id)
		end
		return instance
	end
	local path = string.gsub(selector.path, "^game%.", "")
	local candidates = { game }
	for segment in string.gmatch(path, "[^%.]+") do
		local nextCandidates = {}
		for _, parent in ipairs(candidates) do
			for _, child in ipairs(parent:GetChildren()) do
				if child.Name == segment then
					table.insert(nextCandidates, child)
				end
			end
		end
		candidates = nextCandidates
	end
	if selector.className then
		local matching = {}
		for _, candidate in ipairs(candidates) do
			if candidate.ClassName == selector.className then
				table.insert(matching, candidate)
			end
		end
		candidates = matching
	end
	if selector.ordinal then
		local instance = candidates[selector.ordinal]
		if not instance then
			error("Root ordinal does not exist: " .. selector.path)
		end
		return instance
	end
	if #candidates ~= 1 then
		error(
			if #candidates == 0
				then "Root does not exist: " .. selector.path
				else "Ambiguous root path; supply className and ordinal or instance ID: "
					.. selector.path
		)
	end
	return candidates[1]
end

local SCENE_EXTRA_PROPERTIES = {
	BasePart = {
		"CFrame",
		"Size",
		"Color",
		"Transparency",
		"Reflectance",
		"Material",
		"MaterialVariant",
		"PivotOffset",
		"CastShadow",
		"CanCollide",
		"Anchored",
	},
	Part = { "Shape" },
	MeshPart = { "MeshId", "MeshContent", "TextureID", "TextureContent", "MeshSize", "DoubleSided" },
	SpecialMesh = {
		"MeshId",
		"MeshContent",
		"TextureId",
		"TextureContent",
		"Scale",
		"Offset",
		"MeshType",
		"VertexColor",
	},
	SurfaceAppearance = {
		"ColorMap",
		"ColorMapContent",
		"MetalnessMap",
		"MetalnessMapContent",
		"NormalMap",
		"NormalMapContent",
		"RoughnessMap",
		"RoughnessMapContent",
		"AlphaMode",
		"Color",
	},
	MaterialVariant = {
		"ColorMap",
		"ColorMapContent",
		"MetalnessMap",
		"MetalnessMapContent",
		"NormalMap",
		"NormalMapContent",
		"RoughnessMap",
		"RoughnessMapContent",
		"BaseMaterial",
		"StudsPerTile",
	},
	Decal = {
		"Texture",
		"TextureContent",
		"ColorMap",
		"ColorMapContent",
		"Face",
		"Color3",
		"Transparency",
		"ZIndex",
	},
	Texture = { "StudsPerTileU", "StudsPerTileV", "OffsetStudsU", "OffsetStudsV" },
	Lighting = {
		"Ambient",
		"Brightness",
		"ClockTime",
		"ColorShift_Bottom",
		"ColorShift_Top",
		"EnvironmentDiffuseScale",
		"EnvironmentSpecularScale",
		"ExposureCompensation",
		"FogColor",
		"FogStart",
		"FogEnd",
		"GeographicLatitude",
		"GlobalShadows",
		"OutdoorAmbient",
		"ShadowSoftness",
		"Technology",
		"TimeOfDay",
	},
	Sky = {
		"CelestialBodiesShown",
		"MoonAngularSize",
		"MoonTextureId",
		"SkyboxBk",
		"SkyboxDn",
		"SkyboxFt",
		"SkyboxLf",
		"SkyboxRt",
		"SkyboxUp",
		"StarCount",
		"SunAngularSize",
		"SunTextureId",
	},
	Atmosphere = { "Color", "Decay", "Density", "Glare", "Haze", "Offset" },
	BloomEffect = { "Enabled", "Intensity", "Size", "Threshold" },
	BlurEffect = { "Enabled", "Size" },
	ColorCorrectionEffect = { "Enabled", "Brightness", "Contrast", "Saturation", "TintColor" },
	DepthOfFieldEffect = {
		"Enabled",
		"FarIntensity",
		"FocusDistance",
		"InFocusRadius",
		"NearIntensity",
	},
	SunRaysEffect = { "Enabled", "Intensity", "Spread" },
	Clouds = { "Color", "Cover", "Density", "Enabled" },
}

local function sceneAssetProperty(property: string): boolean
	return string.find(property, "Content") ~= nil
		or string.find(property, "Map") ~= nil
		or string.find(property, "Texture") ~= nil
		or string.find(property, "Skybox") ~= nil
		or property == "MeshId"
		or property == "SunTextureId"
		or property == "MoonTextureId"
end

local function captureSceneRecord(instance: Instance, ids: { [Instance]: string }, schema: any): any
	local parent = instance.Parent
	local record = {
		id = ids[instance],
		parentId = ids[parent],
		instanceId = registerObject(instance),
		name = instance.Name,
		className = instance.ClassName,
		path = scenePath(instance),
		properties = {},
		attributes = {},
		assetReferences = {},
		unreadableProperties = {},
		unavailableOptionalProperties = {},
		unsupportedProperties = {},
	}
	local properties = {}
	for _, property in ipairs(schema[instance.ClassName] or {}) do
		properties[property] = true
	end
	for className, extras in pairs(SCENE_EXTRA_PROPERTIES) do
		if instance:IsA(className) then
			for _, property in ipairs(extras) do
				if properties[property] == nil then
					properties[property] = false
				end
			end
		end
	end
	for className, required in pairs({
		BasePart = {
			"CFrame",
			"Size",
			"Color",
			"Transparency",
			"Reflectance",
			"Material",
			"CastShadow",
		},
		Part = { "Shape" },
		Lighting = { "Ambient", "Brightness", "ClockTime", "GlobalShadows", "OutdoorAmbient" },
		Sky = { "SkyboxBk", "SkyboxDn", "SkyboxFt", "SkyboxLf", "SkyboxRt", "SkyboxUp" },
		Decal = { "Face", "Color3", "Transparency" },
	}) do
		if instance:IsA(className) then
			for _, property in ipairs(required) do
				properties[property] = true
			end
		end
	end
	properties.Source = nil
	properties.ScriptGuid = nil
	for property, discovered in pairs(properties) do
		local ok, value = pcall(function()
			return (instance :: any)[property]
		end)
		if ok then
			local encoded = serializeSceneValue(value, ids)
			record.properties[property] = encoded
			if type(encoded) == "table" and encoded.unsupported then
				table.insert(record.unsupportedProperties, property)
			end
			local uri = if type(encoded) == "string"
				then encoded
				elseif type(encoded) == "table" then encoded.uri
				else nil
			if sceneAssetProperty(property) and uri and uri ~= "" then
				table.insert(
					record.assetReferences,
					{ property = property, uri = uri, assetId = sceneAssetId(uri) }
				)
			end
		elseif discovered and string.sub(property, -7) ~= "Content" then
			table.insert(record.unreadableProperties, property)
		else
			table.insert(record.unavailableOptionalProperties, property)
		end
	end
	local attributesOk, attributes = pcall(function()
		return instance:GetAttributes()
	end)
	if attributesOk then
		for key, value in pairs(attributes) do
			local encoded = serializeSceneValue(value, ids)
			record.attributes[key] = encoded
			if type(encoded) == "table" and encoded.unsupported then
				table.insert(record.unsupportedProperties, "attribute:" .. key)
			end
		end
	end
	local tagsOk, tags = pcall(function()
		return CollectionService:GetTags(instance)
	end)
	record.tags = if tagsOk then tags else {}
	if instance:IsA("MaterialService") then
		local overrides = {}
		local enumOk, materials = pcall(function()
			return Enum.Material:GetEnumItems()
		end)
		if enumOk then
			for _, material in ipairs(materials) do
				local overrideOk, variantName = pcall(function()
					return (instance :: any):GetBaseMaterialOverride(material)
				end)
				local property = "BaseMaterialOverrides." .. material.Name
				if overrideOk and type(variantName) == "string" and variantName ~= "" then
					local override = { variantName = variantName }
					local variantOk, variant = pcall(function()
						return (instance :: any):GetMaterialVariant(material, variantName)
					end)
					if variantOk and typeof(variant) == "Instance" then
						override.variantRef = serializeSceneValue(variant, ids)
					else
						table.insert(record.unreadableProperties, property .. ".variantRef")
					end
					overrides[material.Name] = override
				elseif not overrideOk then
					table.insert(record.unavailableOptionalProperties, property)
				end
			end
		else
			table.insert(record.unavailableOptionalProperties, "BaseMaterialOverrides")
		end
		record.properties.BaseMaterialOverrides = overrides
	end
	if instance:IsA("PVInstance") then
		local pivotOk, pivot = pcall(function()
			return instance:GetPivot()
		end)
		if pivotOk then
			record.pivot = { pivot:GetComponents() }
		end
	end
	if instance:IsA("Terrain") then
		record.geometry =
			{ status = "unsupported", reason = "Terrain voxel geometry is not captured" }
	elseif instance:IsA("BasePart") then
		record.worldCFrame = { instance.CFrame:GetComponents() }
		record.size = { instance.Size.X, instance.Size.Y, instance.Size.Z }
		if instance:IsA("PartOperation") then
			record.geometry = {
				status = "unsupported",
				reason = "CSG geometry is not exposed by the Studio read API",
			}
		elseif instance:IsA("MeshPart") then
			local hasMesh = false
			for _, asset in ipairs(record.assetReferences) do
				if asset.property == "MeshId" or asset.property == "MeshContent" then
					hasMesh = true
				end
			end
			record.geometry = if hasMesh
				then { status = "asset", kind = "MeshPart" }
				else {
					status = "unsupported",
					reason = "MeshPart has no portable mesh URI; Content.Object meshes require geometry extraction",
				}
		elseif instance:IsA("Part") then
			record.geometry = { status = "primitive", kind = instance.Shape.Name }
		elseif instance:IsA("WedgePart") or instance:IsA("CornerWedgePart") then
			record.geometry = { status = "primitive", kind = instance.ClassName }
		else
			record.geometry = {
				status = "unsupported",
				reason = "No exact primitive converter for " .. instance.ClassName,
			}
		end
	end
	return record
end

local function disconnectSceneWatchers(state: any): ()
	for _, connection in ipairs(state.connections or {}) do
		connection:Disconnect()
	end
	state.connections = {}
end

local function watchSceneChange(state: any, instance: Instance, eventName: string): ()
	local ok, connection = pcall(function()
		return (instance :: any)[eventName]:Connect(function()
			state.changed = true
			state.changeReason = state.changeReason or (eventName .. ": " .. scenePath(instance))
		end)
	end)
	if not ok then
		error("Could not monitor scene consistency: " .. eventName .. " at " .. scenePath(instance))
	end
	table.insert(state.connections, connection)
end

local function checkSceneConsistency(state: any): ()
	if state.changed then
		state.metadata.consistent = false
		error(
			"SCENE_CHANGED: Scene was edited during capture; retry. " .. (state.changeReason or "")
		)
	end
end

local function sendSceneChunk(
	state: any,
	records: { any },
	done: boolean,
	message: string?
): boolean
	if state.cancelled or BASE_URL ~= state.baseUrl then
		return false
	end
	local ok = postJson("/scene-chunk", {
		exportId = state.id,
		sessionId = STUDIO_SESSION_ID,
		sequence = state.sequence,
		records = records,
		done = done,
		error = message,
		rootIds = state.rootIds,
		metadata = state.metadata,
		progress = { phase = state.phase, captured = state.captured, total = state.total },
	})
	if ok then
		state.sequence += 1
	else
		state.cancelled = true
	end
	return ok
end

local function captureScene(state: any, request: any): ()
	state.connections = {}
	if state.cancelled then
		return
	end
	state.metadata.consistent = false
	state.metadata.unreadablePropertyCount = 0
	state.metadata.unsupportedPropertyCount = 0
	state.metadata.unsupportedGeometryCount = 0
	local roots = {}
	for _, selector in ipairs(request.roots or {}) do
		table.insert(roots, resolveSceneRoot(selector))
	end
	for _, path in ipairs(request.rootPaths or {}) do
		table.insert(roots, resolveSceneRoot({ path = path }))
	end
	if #roots == 0 then
		table.insert(roots, workspace)
	end
	if request.includeLighting then
		table.insert(roots, game:GetService("Lighting"))
	end
	if request.includeMaterialVariants then
		table.insert(roots, game:GetService("MaterialService"))
	end
	local instances = {}
	local ids = {}
	local parents = {}
	local classes = {}
	local classSet = {}
	local function enqueue(instance: Instance): ()
		if ids[instance] or instance:IsA("LuaSourceContainer") then
			return
		end
		if #instances >= SCENE_MAX_INSTANCES then
			error("Scene exceeds the 250000 instance capture limit")
		end
		local id = "instance-" .. tostring(#instances + 1)
		ids[instance] = id
		parents[instance] = instance.Parent
		watchSceneChange(state, instance, "Changed")
		watchSceneChange(state, instance, "AttributeChanged")
		table.insert(instances, instance)
		if not classSet[instance.ClassName] then
			classSet[instance.ClassName] = true
			table.insert(classes, instance.ClassName)
		end
	end
	for _, root in ipairs(roots) do
		if root:IsA("LuaSourceContainer") then
			error("Scripts are excluded from scene export")
		end
		enqueue(root)
		watchSceneChange(state, root, "DescendantAdded")
		watchSceneChange(state, root, "DescendantRemoving")
		if not table.find(state.rootIds, ids[root]) then
			table.insert(state.rootIds, ids[root])
		end
	end
	local index = 1
	while index <= #instances do
		checkSceneConsistency(state)
		if state.cancelled or BASE_URL ~= state.baseUrl then
			return
		end
		for _, child in ipairs(instances[index]:GetChildren()) do
			enqueue(child)
		end
		index += 1
		if index % 100 == 0 then
			state.total = #instances
			if os.clock() - (state.heartbeatAt or 0) > 2 then
				if not sendSceneChunk(state, {}, false) then
					return
				end
				state.heartbeatAt = os.clock()
			end
			task.wait()
		end
	end
	state.total = #instances
	local schema = {}
	for first = 1, #classes, 64 do
		local batch = {}
		for position = first, math.min(first + 63, #classes) do
			table.insert(batch, classes[position])
		end
		local schemaOk, schemaResult = postJson("/scene-properties", { classes = batch })
		if
			not schemaOk
			or type(schemaResult) ~= "table"
			or type(schemaResult.properties) ~= "table"
		then
			error("Could not load the scene property schema")
		end
		for className, properties in pairs(schemaResult.properties) do
			schema[className] = properties
		end
		state.metadata.propertySchemaSource = schemaResult.source
		checkSceneConsistency(state)
	end
	state.phase = "capturing"
	local records = {}
	local bytes = 0
	for position, instance in ipairs(instances) do
		checkSceneConsistency(state)
		if state.cancelled or BASE_URL ~= state.baseUrl then
			return
		end
		if instance.Parent ~= parents[instance] then
			error("Scene hierarchy changed during capture; retry the export")
		end
		local record = captureSceneRecord(instance, ids, schema)
		state.metadata.unreadablePropertyCount += #record.unreadableProperties
		state.metadata.unsupportedPropertyCount += #record.unsupportedProperties
		if record.geometry and record.geometry.status == "unsupported" then
			state.metadata.unsupportedGeometryCount += 1
		end
		local size = #HttpService:JSONEncode(record)
		if size > SCENE_RECORD_BYTES then
			error("Scene record exceeds the 128 KiB capture limit: " .. record.path)
		end
		if #records >= 64 or bytes + size > SCENE_CHUNK_BYTES then
			if not sendSceneChunk(state, records, false) then
				return
			end
			records = {}
			bytes = 0
		end
		table.insert(records, record)
		bytes += size
		state.captured = position
		if position % 25 == 0 then
			task.wait()
		end
	end
	checkSceneConsistency(state)
	disconnectSceneWatchers(state)
	state.metadata.consistent = true
	state.phase = "complete"
	sendSceneChunk(state, records, true)
end

local function cancelSceneExport(id: string): ()
	if activeSceneExport and activeSceneExport.id == id then
		activeSceneExport.cancelled = true
		disconnectSceneWatchers(activeSceneExport)
	end
end

local function startSceneExport(request: any): ()
	if request.sessionId ~= STUDIO_SESSION_ID then
		return
	end
	local state = {
		id = request.exportId,
		baseUrl = BASE_URL,
		sequence = 0,
		rootIds = {},
		phase = "indexing",
		captured = 0,
		total = 0,
		cancelled = false,
		metadata = {
			schemaVersion = 1,
			consistent = false,
			placeId = tostring(game.PlaceId),
			placeName = game.Name,
			sessionId = STUDIO_SESSION_ID,
			coordinateSystem = "Roblox right-handed Y-up; CFrame is position followed by row-major rotation",
			units = "studs",
			consistency = "Read-only snapshot monitored for property, attribute and hierarchy changes",
			scriptsIncluded = false,
		},
	}
	if sceneExportRunning or scanRunning or patchRunning or manualReplaceRunning then
		sendSceneChunk(state, {}, true, "STUDIO_BUSY: The Studio plugin is busy")
		return
	end
	activeSceneExport = state
	sceneExportRunning = true
	task.spawn(function()
		local ok, message = pcall(captureScene, state, request)
		disconnectSceneWatchers(state)
		if not ok then
			state.metadata.consistent = false
			state.phase = "failed"
			sendSceneChunk(state, {}, true, tostring(message))
		end
		if activeSceneExport == state then
			activeSceneExport = nil
			sceneExportRunning = false
		end
	end)
end
