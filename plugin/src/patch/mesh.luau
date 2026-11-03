--!nocheck
--!nolint
-- luacheck: ignore
---@diagnostic disable: undefined-global, unused-local, unused-function, lowercase-global

local function createMeshPartFromUri(
	targetMeshUri: string,
	options: any,
	partName: string
): (MeshPart?, string?)
	local contentOk, meshContent = pcall(function()
		return Content.fromUri(targetMeshUri)
	end)
	if not contentOk then
		return nil, "Could not create mesh Content: " .. tostring(meshContent)
	end

	task.wait()
	local maxAttempts = 5
	local attempt = 0
	local createOk = false
	local createdOrErr = nil

	while attempt < maxAttempts do
		attempt += 1
		createOk, createdOrErr = pcall(function()
			return AssetService:CreateMeshPartAsync(meshContent, options)
		end)
		if createOk and createdOrErr and createdOrErr:IsA("MeshPart") then
			break
		end

		local errStr = string.lower(tostring(createdOrErr))
		local isRateLimit = string.find(errStr, "limit")
			or string.find(errStr, "rate")
			or string.find(errStr, "429")
			or string.find(errStr, "exceed")
			or string.find(errStr, "too many")
			or string.find(errStr, "throttle")
			or string.find(errStr, "timeout")
			or string.find(errStr, "timed out")
			or string.find(errStr, "curlinfo")

		if isRateLimit and attempt < maxAttempts then
			logToPlugin(
				string.format(
					"[Warning] [TrapSpoofer] MeshPart rate limit hit on '%s'. Waiting 5s before retry (%d/%d)...",
					partName,
					attempt,
					maxAttempts
				)
			)
			task.wait(5)
		else
			break
		end
	end

	if not createOk or not createdOrErr or not createdOrErr:IsA("MeshPart") then
		if createOk and createdOrErr then
			pcall(function()
				createdOrErr:Destroy()
			end)
		end
		return nil, "CreateMeshPartAsync failed: " .. tostring(createdOrErr)
	end
	return createdOrErr :: MeshPart, nil
end

-- CreateMeshPartAsync templates reused per mesh URI + fidelity within one patch batch.
local meshTemplateCache: { [string]: any } = {}

local function clearMeshTemplateCache()
	for _, template in pairs(meshTemplateCache) do
		if typeof(template) == "Instance" then
			pcall(function()
				template:Destroy()
			end)
		end
	end
	table.clear(meshTemplateCache)
end

local function getMeshTemplate(
	targetMeshUri: string,
	options: any,
	partName: string
): (MeshPart?, string?)
	local key = table.concat({
		targetMeshUri,
		tostring(options.CollisionFidelity),
		tostring(options.RenderFidelity),
		tostring(options.FluidFidelity),
	}, "|")
	local deadline = os.clock() + 120
	while meshTemplateCache[key] == "loading" and os.clock() < deadline do
		task.wait(0.1)
	end
	local cached = meshTemplateCache[key]
	if typeof(cached) == "Instance" then
		return cached, nil
	end
	meshTemplateCache[key] = "loading"
	local created, err = createMeshPartFromUri(targetMeshUri, options, partName)
	meshTemplateCache[key] = created
	return created, err
end

local SURFACE_MAPS = { "ColorMap", "NormalMap", "MetalnessMap", "RoughnessMap" }

local function snapshotAppearance(meshObj: MeshPart): any
	local snapshot = { surfaces = {} }
	pcall(function()
		snapshot.Color = meshObj.Color
		snapshot.Material = meshObj.Material
		snapshot.Transparency = meshObj.Transparency
		snapshot.TextureID = meshObj.TextureID
	end)
	for _, child in ipairs(meshObj:GetChildren()) do
		if child:IsA("SurfaceAppearance") then
			local maps = {}
			for _, property in ipairs(SURFACE_MAPS) do
				pcall(function()
					maps[property] = (child :: any)[property]
				end)
			end
			snapshot.surfaces[child] = maps
		end
	end
	return snapshot
end

local function restoreAppearance(meshObj: MeshPart, snapshot: any)
	for _, property in ipairs({ "Color", "Material", "Transparency" }) do
		if snapshot[property] ~= nil then
			pcall(function()
				if (meshObj :: any)[property] ~= snapshot[property] then
					(meshObj :: any)[property] = snapshot[property]
				end
			end)
		end
	end
	for surface, maps in pairs(snapshot.surfaces) do
		for property, value in pairs(maps) do
			pcall(function()
				if surface.Parent and (surface :: any)[property] ~= value then
					(surface :: any)[property] = value
				end
			end)
		end
	end
end

local function applyMeshPartInPlace(
	meshObj: MeshPart,
	targetMeshUri: string,
	targetTextureUri: string?,
	expectedMeshUri: string?,
	expectedTextureUri: string?,
	preserveSize: boolean?,
	validateTarget: (() -> boolean)?
): (boolean, string?)
	local originalParent = meshObj.Parent
	local originalName = meshObj.Name
	local options: any = {
		CollisionFidelity = meshObj.CollisionFidelity,
		RenderFidelity = meshObj.RenderFidelity,
	}
	pcall(function()
		options.FluidFidelity = (meshObj :: any).FluidFidelity
	end)

	local originalTexture = ""
	pcall(function()
		originalTexture = meshObj.TextureID
	end)
	local temporaryMesh, createErr = getMeshTemplate(targetMeshUri, options, meshObj.Name)
	if not temporaryMesh then
		return false, createErr
	end

	local stillValid = pcall(function()
		return meshObj.Parent
	end)
	if not stillValid or meshObj.Parent == nil then
		return false, "Original MeshPart was destroyed while loading replacement mesh"
	end
	if meshObj.Parent ~= originalParent or meshObj.Name ~= originalName then
		return false, "Original MeshPart moved while loading replacement mesh"
	end
	if validateTarget and not validateTarget() then
		return false, "Mesh target path changed while loading replacement mesh"
	end
	if RunService:IsRunning() or not RunService:IsEdit() then
		return false, "Studio left Edit mode while loading replacement mesh"
	end
	for property, expected in pairs({ MeshId = expectedMeshUri, TextureID = expectedTextureUri }) do
		local readOk, current = pcall(function()
			return (meshObj :: any)[property]
		end)
		local currentUri = contentValueToString(current) or (if current == "" then "" else nil)
		local targetUri = if property == "MeshId" then targetMeshUri else targetTextureUri
		if
			not readOk or (currentUri ~= expected and (not targetUri or currentUri ~= targetUri))
		then
			return false, "Studio mesh reference changed while loading replacement; scan again"
		end
	end

	-- ApplyMesh can reset texture/appearance: snapshot right before it (no yield in between).
	local appearance = snapshotAppearance(meshObj)
	if appearance.TextureID ~= nil and appearance.TextureID ~= "" then
		originalTexture = appearance.TextureID
	end
	local applyOk, applyErr = pcall(function()
		meshObj:ApplyMesh(temporaryMesh)
		if preserveSize == false then
			meshObj.Size = temporaryMesh.MeshSize
		end
	end)
	if not applyOk then
		return false, tostring(applyErr)
	end

	local textureToApply = targetTextureUri or originalTexture
	local textureOk, textureErr = pcall(function()
		meshObj.TextureID = textureToApply
	end)
	restoreAppearance(meshObj, appearance)
	if not textureOk then
		return false, "Mesh applied but texture update failed: " .. tostring(textureErr)
	end
	local finalTexture = ""
	pcall(function()
		finalTexture = meshObj.TextureID
	end)
	return true,
		nil,
		{
			hadTexture = textureToApply ~= "",
			texturePreserved = textureToApply ~= "" and finalTexture == textureToApply,
		}
end
