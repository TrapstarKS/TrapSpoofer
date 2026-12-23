--!nolint UnknownGlobal
--!nocheck
--!nolint

-- luacheck: ignore
---@diagnostic disable: undefined-global, unused-local, unused-function, lowercase-global

local BLOCKED_SET_PROPERTIES: { [string]: boolean } = {
	Parent = true,
	ClassName = true,
	Source = true,
}

local VALID_PATCH_ACTIONS: { [string]: boolean } = {
	setProperty = true,
	replaceEmotes = true,
	replaceAccessories = true,
	replaceTags = true,
	replaceAttribute = true,
	replaceScriptSource = true,
	replaceMeshPart = true,
	replaceAnimationClip = true,
}

local function normalizeAssetId(value: any): string?
	if value == nil then
		return nil
	end

	local str = string.lower(tostring(value))
	if str == "" then
		return nil
	end

	if string.find(str, "&version=", 1, true) then
		local url = str:gsub("^https?://", ""):gsub("^www%.", "")
		local id = url:match("^roblox%.com/asset/?%?id=(%d+)&version=%d+$")
		if id then
			return if #id <= 20 then id else nil
		end
	end

	local assetId = string.match(str, "^rbxassetid://(%d+)$")
		or string.match(str, "^rbxasset://(%d+)$")
		or string.match(str, "^id=(%d+)$")
		or string.match(str, "[?&]id=(%d+)$")
		or string.match(str, "roblox%.com/asset/%?id=(%d+)$")
		or string.match(str, "roblox%.com/library/(%d+)$")
		or string.match(str, "roblox%.com/catalog/(%d+)$")
		or string.match(str, "create%.roblox%.com/marketplace/asset/(%d+)$")
		or string.match(str, "^%d+$")

	if not assetId or #assetId > 20 then
		return nil
	end

	return assetId
end

local function toAssetUri(value: any): string?
	local assetId = normalizeAssetId(value)
	return if assetId then "rbxassetid://" .. assetId else nil
end

local CONTENT_PROPERTIES: { [string]: boolean } = {
	AnimationId = true,
	AnimationContent = true,
	SoundId = true,
	AudioContent = true,
	MeshId = true,
	MeshContent = true,
	TextureId = true,
	["TextureID"] = true,
	Texture = true,
	Image = true,
	HoverImage = true,
	PressedImage = true,
	Graphic = true,
	ShirtTemplate = true,
	PantsTemplate = true,
	Video = true,
	Asset = true,
	SkyboxBk = true,
	SkyboxDn = true,
	SkyboxFt = true,
	SkyboxLf = true,
	SkyboxRt = true,
	SkyboxUp = true,
	SunTextureId = true,
	MoonTextureId = true,
	ReferenceMeshId = true,
	CageMeshId = true,
	ColorMap = true,
	MetalnessMap = true,
	NormalMap = true,
	RoughnessMap = true,
	BaseTextureId = true,
	OverlayTextureId = true,
	ClimbAnimation = true,
	FallAnimation = true,
	IdleAnimation = true,
	JumpAnimation = true,
	RunAnimation = true,
	SwimAnimation = true,
	WalkAnimation = true,
	MoodAnimation = true,
}

local NUMBER_ASSET_PROPERTIES: { [string]: boolean } = {
	Face = true,
	Head = true,
	LeftArm = true,
	LeftLeg = true,
	RightArm = true,
	RightLeg = true,
	Torso = true,
	GraphicTShirt = true,
	Pants = true,
	Shirt = true,
	PackageId = true,
	AssetId = true,
}

local function buildContentValue(value: any): any
	local uri = toAssetUri(value) or tostring(value)
	local ok, contentObj = pcall(function()
		-- luacheck: ignore
		return (Content :: any).fromUri(uri)
	end)
	if ok and contentObj then
		return contentObj
	end
	local ok2, contentObj2 = pcall(function()
		-- luacheck: ignore
		return (Content :: any).new(uri)
	end)
	if ok2 and contentObj2 then
		return contentObj2
	end
	return nil
end

local function coercePropertyValue(obj: Instance, property: string, value: any): any
	local readOk, currentValue = pcall(function()
		return (obj :: any)[property]
	end)

	if readOk then
		if type(currentValue) == "number" then
			local assetId = normalizeAssetId(value)
			return if assetId then tonumber(assetId) else tonumber(value) or value
		elseif typeof(currentValue) == "ContentId" or typeof(currentValue) == "string" then
			return toAssetUri(value) or tostring(value)
		elseif typeof(currentValue) == "Content" then
			local contentObj = buildContentValue(value)
			if contentObj ~= nil then
				return contentObj
			end
			return toAssetUri(value) or tostring(value)
		end
	end

	if CONTENT_PROPERTIES[property] then
		return toAssetUri(value) or tostring(value)
	end

	if NUMBER_ASSET_PROPERTIES[property] then
		local assetId = normalizeAssetId(value)
		return if assetId then tonumber(assetId) else tonumber(value) or value
	end

	return value
end

local function validatePropertyName(property: any): (boolean, string?)
	if type(property) ~= "string" or property == "" or #property > 200 then
		return false, "Invalid patch property"
	end
	if string.find(property, "%z") then
		return false, "Invalid patch property"
	end
	return true, nil
end

local function normalizePatch(rawPatch: any): (Patch?, string?)
	if type(rawPatch) ~= "table" then
		return nil, "Patch must be a table"
	end
	if rawPatch.token == nil or tostring(rawPatch.token) == "" then
		return nil, "Patch is missing token"
	end
	if type(rawPatch.action) ~= "string" or rawPatch.action == "" then
		return nil, "Patch is missing action"
	end
	if not VALID_PATCH_ACTIONS[rawPatch.action] then
		return nil, "Unsupported patch action: " .. tostring(rawPatch.action)
	end

	local property = ""
	if rawPatch.property ~= nil then
		local okProperty, propertyErr = validatePropertyName(rawPatch.property)
		if not okProperty then
			return nil, propertyErr
		end
		property = rawPatch.property
	elseif rawPatch.action == "setProperty" or rawPatch.action == "replaceAttribute" then
		return nil, "Patch action '" .. rawPatch.action .. "' requires a property name"
	end

	return {
		token = tostring(rawPatch.token),
		fullName = if rawPatch.fullName ~= nil then tostring(rawPatch.fullName) else nil,
		action = rawPatch.action :: PatchAction,
		property = property,
		animationMode = rawPatch.animationMode,
		expectedValue = rawPatch.expectedValue,
		operationId = rawPatch.operationId,
		value = rawPatch.value,
		meshId = if rawPatch.meshId ~= nil then tostring(rawPatch.meshId) else nil,
		textureId = if rawPatch.textureId ~= nil then tostring(rawPatch.textureId) else nil,
		expectedMeshId = rawPatch.expectedMeshId,
		expectedTextureId = rawPatch.expectedTextureId,
	},
		nil
end

local function decodeJsonTable(value: any, label: string): (any?, string?)
	if type(value) ~= "string" then
		return nil, label .. " must be a JSON string"
	end

	local ok, decoded = pcall(function()
		return HttpService:JSONDecode(value)
	end)
	if not ok or type(decoded) ~= "table" then
		return nil, "Invalid JSON " .. string.lower(label)
	end

	return decoded, nil
end

local function validateTags(decoded: any): (boolean, string?)
	if type(decoded) ~= "table" then
		return false, "Invalid JSON tags"
	end
	if #decoded > MAX_TAGS_PER_OBJECT then
		return false, "Too many tags"
	end

	local count = 0
	for key in pairs(decoded) do
		if type(key) ~= "number" or key < 1 or key % 1 ~= 0 then
			return false, "Tags must be an array"
		end
		count += 1
	end
	if count ~= #decoded then
		return false, "Tags must be an array"
	end

	for _, tag in ipairs(decoded) do
		if type(tag) ~= "string" or tag == "" or #tag > MAX_TAG_BYTES then
			return false, "Invalid tag"
		end
	end

	return true, nil
end

local animationClipCache: { [string]: AnimationClip } = {}
local animationClipOrder: { string } = {}

local function clearAnimationClipCache()
	for _, clip in pairs(animationClipCache) do
		clip:Destroy()
	end
	table.clear(animationClipCache)
	table.clear(animationClipOrder)
end

local function hasAnimationClipData(clip: Instance): boolean
	if clip:IsA("KeyframeSequence") then
		return clip:FindFirstChildWhichIsA("Keyframe") ~= nil
	elseif clip:IsA("CurveAnimation") then
		for _, descendant in ipairs(clip:GetDescendants()) do
			if
				descendant:IsA("FloatCurve")
				or descendant:IsA("Vector3Curve")
				or descendant:IsA("EulerRotationCurve")
				or descendant:IsA("RotationCurve")
			then
				return true
			end
		end
	end
	return false
end

local function cloneAnimationClip(source: AnimationClip): AnimationClip
	local clip = source:Clone()
	if not clip then
		error("Animation clip cannot be cloned; the original Animation was preserved")
	end
	if #clip:GetDescendants() ~= #source:GetDescendants() then
		clip:Destroy()
		error("Animation clip could not be cloned completely; the original Animation was preserved")
	end
	clip.Archivable = true
	return clip
end

local function loadAnimationClip(assetId: string): AnimationClip
	local cached = animationClipCache[assetId]
	if cached then
		return cloneAnimationClip(cached)
	end
	local clip
	for attempt = 1, 3 do
		local source = game:GetService("AnimationClipProvider")
			:GetAnimationClipAsync("rbxassetid://" .. assetId)
		if not source or not (source:IsA("KeyframeSequence") or source:IsA("CurveAnimation")) then
			error("Roblox did not return a KeyframeSequence or CurveAnimation")
		end
		if hasAnimationClipData(source) then
			clip = cloneAnimationClip(source)
			break
		end
		if attempt < 3 then
			task.wait(0.25 * attempt)
		end
	end
	if not clip then
		error("Roblox returned an empty animation clip; the original Animation was preserved")
	end
	clip.Archivable = true
	if #animationClipOrder >= 64 then
		local oldest = table.remove(animationClipOrder, 1)
		animationClipCache[oldest]:Destroy()
		animationClipCache[oldest] = nil
	end
	animationClipCache[assetId] = clip
	table.insert(animationClipOrder, assetId)
	return cloneAnimationClip(clip)
end

local function replaceAnimationClip(obj: Instance, patch: Patch): (boolean, string?)
	local mode = patch.animationMode
	if mode ~= "clip_parent" and mode ~= "clip_parent_id" and mode ~= "clip_replace" then
		return false, "Invalid animation clip mode"
	end
	local assetId = normalizeAssetId(patch.value)
	if not assetId then
		return false, "Invalid animation asset ID"
	end
	if obj:IsA("AnimationClip") then
		if
			mode == "clip_replace"
			and obj:GetAttribute("TrapSpooferClipAssetId") == assetId
			and obj:GetAttribute("TrapSpooferClipContainer") == false
			and hasAnimationClipData(obj)
		then
			return true, nil
		end
		return false, "Target is already a clip with a different mode or asset; scan again"
	end
	if not obj:IsA("Animation") then
		return false, "Target is not an Animation; scan again"
	end
	local originalParent = obj.Parent
	local originalParentParent = if originalParent then originalParent.Parent else nil
	local oldName = obj.Name
	local oldId = obj.AnimationId
	local expected = normalizeAssetId(patch.expectedValue)
	if patch.expectedValue ~= nil and not expected then
		return false, "Invalid original animation asset ID"
	end
	if expected and normalizeAssetId(oldId) ~= expected and normalizeAssetId(oldId) ~= assetId then
		return false, "Animation changed since the scan; scan again"
	end
	local previousClip = if originalParent
			and originalParent:IsA("AnimationClip")
			and originalParent:GetAttribute("TrapSpooferClipContainer") == true
		then originalParent
		else nil
	local sourceId = expected or normalizeAssetId(oldId) or assetId
	local clip = previousClip
	if previousClip then
		local previousAssetId = previousClip:GetAttribute("TrapSpooferClipAssetId")
		if previousAssetId ~= assetId and previousAssetId ~= sourceId then
			return false,
				"Existing clip belongs to another asset; move the Animation out and scan again"
		end
		if not hasAnimationClipData(previousClip) then
			return false,
				"Existing clip has no animation data; the original Animation was preserved"
		end
	else
		-- The uploaded ID may not be available in Studio yet. Prefer the original
		-- asset so the native clip and its metadata do not depend on that upload.
		local loaded, result = pcall(loadAnimationClip, sourceId)
		if not loaded and sourceId ~= assetId then
			local originalError = result
			loaded, result = pcall(loadAnimationClip, assetId)
			if not loaded then
				result = tostring(originalError) .. "; replacement clip: " .. tostring(result)
			end
		end
		if not loaded then
			return false,
				"Could not load animation clip; the original Animation was preserved: " .. tostring(
					result
				)
		end
		clip = result
	end
	if
		getRegisteredObject(patch.token) ~= obj
		or obj.Parent ~= originalParent
		or obj.AnimationId ~= oldId
		or obj.Name ~= oldName
		or (originalParent and originalParent.Parent ~= originalParentParent)
	then
		if not previousClip then
			clip:Destroy()
		end
		return false, "Animation changed while loading its clip; scan again"
	end
	local isParentMode = mode ~= "clip_replace"
	local desiredId = if mode == "clip_parent_id" then "rbxassetid://" .. assetId else oldId
	if mode == "clip_parent" and expected and normalizeAssetId(oldId) ~= expected then
		desiredId = patch.expectedValue
	end
	local oldAttributes = if previousClip then clip:GetAttributes() else nil
	local oldTags = if previousClip then CollectionService:GetTags(clip) else nil
	local moved = {}
	local ok, err = pcall(function()
		if not previousClip then
			clip.Name = oldName
		end
		for key, value in pairs(obj:GetAttributes()) do
			if clip:GetAttribute(key) == nil then
				clip:SetAttribute(key, value)
			end
		end
		for _, tag in ipairs(CollectionService:GetTags(obj)) do
			CollectionService:AddTag(clip, tag)
		end
		clip:SetAttribute("TrapSpooferClipAssetId", assetId)
		clip:SetAttribute("TrapSpooferClipContainer", isParentMode)
		if not previousClip then
			clip.Parent = originalParent
		end
		if isParentMode then
			if obj.AnimationId ~= desiredId then
				obj.AnimationId = desiredId
			end
			if obj.Parent ~= clip then
				obj.Parent = clip
			end
		else
			for _, child in ipairs(obj:GetChildren()) do
				table.insert(moved, { child = child, parent = obj })
				child.Parent = clip
			end
			obj.Parent = nil
		end
	end)
	if not ok then
		local rollbackErrors = {}
		local function restore(callback)
			local restored, restoreError = pcall(callback)
			if not restored then
				table.insert(rollbackErrors, tostring(restoreError))
			end
		end
		for index = #moved, 1, -1 do
			local entry = moved[index]
			restore(function()
				if entry.child.Parent ~= entry.parent then
					entry.child.Parent = entry.parent
				end
			end)
		end
		restore(function()
			if obj.Parent ~= originalParent then
				obj.Parent = originalParent
			end
		end)
		restore(function()
			if obj.AnimationId ~= oldId then
				obj.AnimationId = oldId
			end
		end)
		if previousClip then
			restore(function()
				for key in pairs(clip:GetAttributes()) do
					if oldAttributes[key] == nil then
						clip:SetAttribute(key, nil)
					end
				end
				for key, value in pairs(oldAttributes) do
					clip:SetAttribute(key, value)
				end
				for _, tag in ipairs(CollectionService:GetTags(clip)) do
					if not table.find(oldTags, tag) then
						CollectionService:RemoveTag(clip, tag)
					end
				end
			end)
		elseif #rollbackErrors == 0 then
			clip:Destroy()
		end
		if #rollbackErrors > 0 then
			return false,
				tostring(err) .. "; rollback incomplete (clip retained): " .. table.concat(
					rollbackErrors,
					"; "
				)
		end
		return false, tostring(err)
	end
	if not isParentMode then
		replaceRegisteredObject(patch.token, clip)
		obj:Destroy()
	end
	return true, nil
end

local patchMeshStats = { swapped = 0, texturesPreserved = 0, texturesLost = 0 }
-- Set by the bridge poll loop when the app cancels or times out an operation.
local cancelledPatchOperationId: string? = nil
-- Per-patch success lines (each with a GetFullName and an Output entry) are
-- capped for large batches; applyPatches logs a summary of the rest.
local patchLogBudget = { remaining = math.huge, suppressed = 0 }

function patchLogBudget.allow(): boolean
	if patchLogBudget.remaining > 0 then
		patchLogBudget.remaining -= 1
		return true
	end
	patchLogBudget.suppressed += 1
	return false
end

local function applyPatch(patch: Patch): (boolean, string?)
	local obj = getRegisteredObject(patch.token)
	if not obj then
		return false, "Studio object no longer exists; scan again"
	end

	local initialParentValid = pcall(function()
		return obj.Parent
	end)
	if not initialParentValid or obj.Parent == nil then
		return false, "Studio object was destroyed or deparented before patching"
	end
	if patch.expectedValue ~= nil and patch.action ~= "replaceAnimationClip" then
		local property = if patch.action == "replaceScriptSource" then "Source" else patch.property
		local readOk, current = pcall(function()
			if patch.action == "replaceAttribute" then
				return obj:GetAttribute(property)
			end
			return (obj :: any)[property]
		end)
		if not readOk or contentValueToString(current) ~= patch.expectedValue then
			local desired = if patch.action == "replaceScriptSource"
				then patch.value
				else toAssetUri(patch.value) or contentValueToString(patch.value)
			if readOk and desired ~= nil and contentValueToString(current) == desired then
				return true, nil
			end
			return false, "Studio value changed since scanning; scan again"
		end
	end

	if patch.action == "replaceAnimationClip" then
		return replaceAnimationClip(obj, patch)
	elseif patch.action == "setProperty" then
		if string.sub(patch.property, 1, 14) == "__Attribute__:" then
			local attr = string.sub(patch.property, 15)
			local okProperty, propertyErr = validatePropertyName(attr)
			if not okProperty then
				return false, propertyErr
			end
			local ok, err = pcall(function()
				obj:SetAttribute(attr, tonumber(patch.value) or patch.value)
			end)
			if ok and patchLogBudget.allow() then
				logToPlugin(
					string.format(
						"[TrapSpoofer] Replaced attribute '%s' on %s -> '%s'",
						attr,
						pcall(function()
							return obj:GetFullName()
						end)
								and obj:GetFullName()
							or obj.Name,
						tostring(patch.value)
					)
				)
			end
			return ok, err
		end

		if BLOCKED_SET_PROPERTIES[patch.property] then
			return false, "Property cannot be set with setProperty"
		end

		local coerced = coercePropertyValue(obj, patch.property, patch.value)
		local ok, err = pcall(function()
			(obj :: any)[patch.property] = coerced
		end)
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin(
				string.format(
					"[TrapSpoofer] Replaced property '%s' on %s -> '%s'",
					patch.property,
					objFullName,
					tostring(patch.value)
				)
			)
		end
		return ok, err
	elseif patch.action == "replaceEmotes" then
		if not obj:IsA("HumanoidDescription") then
			return false, "replaceEmotes target is not a HumanoidDescription"
		end
		local decoded, decodeErr = decodeJsonTable(patch.value, "Emotes")
		if not decoded then
			return false, decodeErr
		end
		local ok, err = pcall(function()
			(obj :: any):SetEmotes(decoded)
		end)
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin("[TrapSpoofer] Replaced emotes on " .. objFullName)
		end
		return ok, err
	elseif patch.action == "replaceAccessories" then
		if not obj:IsA("HumanoidDescription") then
			return false, "replaceAccessories target is not a HumanoidDescription"
		end
		local decoded, decodeErr = decodeJsonTable(patch.value, "Accessories")
		if not decoded then
			return false, decodeErr
		end
		local ok, err = pcall(function()
			(obj :: any):SetAccessories(decoded)
		end)
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin("[TrapSpoofer] Replaced accessories on " .. objFullName)
		end
		return ok, err
	elseif patch.action == "replaceTags" then
		local decoded, decodeErr = decodeJsonTable(patch.value, "Tags")
		if not decoded then
			return false, decodeErr
		end
		local validTags, tagErr = validateTags(decoded)
		if not validTags then
			return false, tagErr
		end
		local ok, err = pcall(function()
			local newTagSet: { [string]: boolean } = {}
			for _, newTag in ipairs(decoded) do
				newTagSet[newTag] = true
			end
			for _, oldTag in ipairs(CollectionService:GetTags(obj)) do
				if
					not newTagSet[oldTag]
					and (isAssetFormat(oldTag) or stringContainsAssetReference(oldTag))
				then
					CollectionService:RemoveTag(obj, oldTag)
				end
			end
			for _, newTag in ipairs(decoded) do
				CollectionService:AddTag(obj, newTag)
			end
		end)
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin(
				string.format("[TrapSpoofer] Replaced %d tag(s) on %s", #decoded, objFullName)
			)
		end
		return ok, err
	elseif patch.action == "replaceAttribute" then
		local okProperty, propertyErr = validatePropertyName(patch.property)
		if not okProperty then
			return false, propertyErr
		end
		local ok, err = pcall(function()
			obj:SetAttribute(patch.property, patch.value)
		end)
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin(
				string.format(
					"[TrapSpoofer] Replaced attribute '%s' on %s -> '%s'",
					patch.property,
					objFullName,
					tostring(patch.value)
				)
			)
		end
		return ok, err
	elseif patch.action == "replaceScriptSource" then
		if not obj:IsA("LuaSourceContainer") or obj.ClassName == "CoreScript" then
			return false, "Target is not a script"
		end

		local source
		if type(patch.value) == "table" then
			local readOk, current = pcall(function()
				return (obj :: any).Source
			end)
			if not readOk or not current or current == "" then
				return false, "Could not read source to apply ID mapping"
			end
			source = current
			for oldId, newId in pairs(patch.value) do
				local oId, nId = tostring(oldId), tostring(newId)
				local safePattern = "([=:{,]%s*)" .. oId .. "(%f[%D])"
				source = string.gsub(source, safePattern, "%1" .. nId .. "%2")
				source = string.gsub(source, "rbxassetid://" .. oId, "rbxassetid://" .. nId)
				source =
					string.gsub(source, "(roblox%.com/[Aa]sset/%?[Ii][Dd]=)" .. oId, "%1" .. nId)
			end
		elseif type(patch.value) == "string" then
			source = patch.value
		else
			source = tostring(patch.value or "")
		end

		local ok, err
		if #source >= 200000 then
			ok, err = pcall(function()
				ScriptEditorService:UpdateSourceAsync(obj :: any, function(current: string): string
					if patch.expectedValue ~= nil and current ~= patch.expectedValue then
						error("Studio source changed since scanning; scan again")
					end
					return source
				end)
			end)
		else
			ok, err = pcall(function()
				(obj :: any).Source = source
			end)
		end
		if ok and patchLogBudget.allow() then
			local objFullName = "?"
			pcall(function()
				objFullName = obj:GetFullName()
			end)
			logToPlugin("[TrapSpoofer] Replaced script source in " .. objFullName)
		end
		return ok, err
	elseif patch.action == "replaceMeshPart" then
		if not obj:IsA("MeshPart") then
			return false, "replaceMeshPart target is not a MeshPart"
		end

		local meshObj = obj :: MeshPart
		local targetMeshUri = if patch.meshId then toAssetUri(patch.meshId) else nil
		local targetTextureUri = if patch.textureId then toAssetUri(patch.textureId) else nil

		if patch.meshId and not targetMeshUri then
			return false, "Invalid meshId"
		end
		if patch.textureId and not targetTextureUri then
			return false, "Invalid textureId"
		end
		if not targetMeshUri and not targetTextureUri then
			return false, "replaceMeshPart requires meshId or textureId"
		end
		local readOk, currentMeshUri, currentTextureUri = pcall(function()
			return meshObj.MeshId, meshObj.TextureID
		end)
		if not readOk then
			return false, "Could not read current mesh references"
		end
		if
			(
				patch.expectedMeshId
				and currentMeshUri ~= patch.expectedMeshId
				and currentMeshUri ~= targetMeshUri
			)
			or (
				patch.expectedTextureId
				and currentTextureUri ~= patch.expectedTextureId
				and currentTextureUri ~= targetTextureUri
			)
		then
			return false, "Studio mesh reference changed since scanning; scan again"
		end
		if
			(not targetMeshUri or currentMeshUri == targetMeshUri)
			and (not targetTextureUri or currentTextureUri == targetTextureUri)
		then
			return true, nil
		end

		if not targetMeshUri or currentMeshUri == targetMeshUri then
			local ok, err = pcall(function()
				meshObj.TextureID = targetTextureUri :: string
			end)
			return ok, err
		end

		local replaceOk, replaceErr, meshInfo = applyMeshPartInPlace(
			meshObj,
			targetMeshUri,
			targetTextureUri,
			patch.expectedMeshId,
			patch.expectedTextureId
		)
		if not replaceOk then
			return false, replaceErr
		end
		patchMeshStats.swapped += 1
		if meshInfo and meshInfo.hadTexture then
			if meshInfo.texturePreserved then
				patchMeshStats.texturesPreserved += 1
			else
				patchMeshStats.texturesLost += 1
			end
		end
		if not patchLogBudget.allow() then
			return true, nil
		end

		local objFullName = "?"
		pcall(function()
			objFullName = meshObj:GetFullName()
		end)
		logToPlugin(
			string.format(
				"[TrapSpoofer] Replaced MeshPart '%s' in place: mesh=%s texture=%s",
				objFullName,
				targetMeshUri,
				targetTextureUri or "(preserved)"
			)
		)
		return true, nil
	end

	return false, "Unsupported patch action: " .. tostring(patch.action)
end

local function applyPatches(patches: any)
	if patchRunning then
		logToPlugin("[Warning] Patch batch already running")
		return
	end
	if type(patches) ~= "table" then
		logToPlugin("[Warning] Invalid patch batch")
		return
	end
	if #patches > MAX_PATCHES_PER_BATCH then
		logToPlugin(
			"[Warning] Large patch batch: "
				.. tostring(#patches)
				.. " patches - processing will yield frequently"
		)
	end
	if scanRunning then
		logToPlugin("[Warning] Scan already running; skipping patch batch")
		return
	end
	if manualReplaceRunning then
		logToPlugin("[Warning] Manual replacement is running; skipping patch batch")
		return
	end

	local operationId = patches[1] and patches[1].operationId
	patchRunning = true
	patchMeshStats = { swapped = 0, texturesPreserved = 0, texturesLost = 0 }
	local cancelled = false
	local function isCancelled(): boolean
		cancelled = cancelled or (operationId ~= nil and cancelledPatchOperationId == operationId)
		return cancelled
	end
	setPluginGuiStatus(string.format("Applying %d replacement(s)...", #patches))
	local recording: any = nil
	local succeeded = 0
	local failed = 0
	local failedPatchesList = {}

	pcall(function()
		recording = ChangeHistoryService:TryBeginRecording("TrapSpoofer Pre-Patch")
	end)

	local function finishPatch()
		if recording then
			pcall(function()
				ChangeHistoryService:FinishRecording(
					recording,
					Enum.FinishRecordingOperation.Commit
				)
			end)
			recording = nil
		end
		patchRunning = false
		clearAnimationClipCache()
		clearMeshTemplateCache()
	end

	local totalPatches = #patches
	local startedAt = os.clock()
	patchLogBudget.remaining = if totalPatches > 100 then 25 else math.huge
	patchLogBudget.suppressed = 0
	local failureLogsLeft = 100
	local failureLogsSuppressed = 0

	-- The batch size slider trades Studio smoothness for speed: it caps the
	-- patches and the time spent per frame before yielding one frame.
	local currentBatchSize = math.clamp(manualBatchSize, 10, 500)
	local frameBudget = if currentBatchSize <= 25
		then 0.008
		elseif currentBatchSize <= 80 then 0.012
		elseif currentBatchSize <= 180 then 0.02
		else 0.03
	local patchesSinceYield = 0

	local frameStart = os.clock()
	local lastProgressPost = 0
	local progressInFlight = false

	-- Progress is sent in the background so the patch loop never waits on HTTP;
	-- `ordered` waits for an in-flight post and sends synchronously.
	local function postPatchProgress(heartbeat: boolean, ordered: boolean)
		local payload = {
			operationId = operationId,
			current = succeeded + failed,
			total = totalPatches,
			heartbeat = if heartbeat then true else nil,
		}
		if ordered then
			while progressInFlight do
				task.wait()
			end
			pcall(postJson, "/patch-progress", payload)
			return
		end
		if progressInFlight then
			return
		end
		progressInFlight = true
		task.spawn(function()
			pcall(postJson, "/patch-progress", payload)
			progressInFlight = false
		end)
	end

	local function showApplyProgress()
		if type(setPluginProgress) == "function" then
			setPluginProgress("apply", succeeded + failed, totalPatches, nil)
		end
	end
	showApplyProgress()

	local function isRateLimitError(err: any): boolean
		local errStr = string.lower(tostring(err))
		return (
			string.find(errStr, "limit")
			or string.find(errStr, "rate")
			or string.find(errStr, "429")
			or string.find(errStr, "exceed")
			or string.find(errStr, "too many")
			or string.find(errStr, "throttle")
			or string.find(errStr, "timeout")
			or string.find(errStr, "timed out")
		) ~= nil
	end

	local function runPatchWithRetry(patch: Patch): (boolean, any)
		local maxAttempts = 5
		local attempt = 0
		local ok, patchOk, patchErr

		while attempt < maxAttempts do
			attempt += 1
			ok, patchOk, patchErr = pcall(function()
				return applyPatch(patch)
			end)

			if ok and patchOk then
				return true, nil
			end

			local err = if ok then patchErr else patchOk
			if isRateLimitError(err) and attempt < maxAttempts then
				local patchName = patch.fullName or patch.token or "unknown"
				logToPlugin(
					string.format(
						"[Warning] [TrapSpoofer] Rate limit hit applying patch to '%s'. Waiting 5s before retry (%d/%d)...",
						tostring(patchName),
						attempt,
						maxAttempts
					)
				)
				task.wait(5)
			else
				return false, err
			end
		end

		return false, if ok then patchErr else patchOk
	end

	local function recordPatchOutcome(patch: Patch, patchOk: boolean, err: any)
		if patchOk then
			succeeded += 1
			return
		end
		failed += 1
		local patchName = patch.fullName or patch.token or "unknown patch"
		local failedId = patch.token or patch.id or patchName
		table.insert(failedPatchesList, failedId)

		if failureLogsLeft <= 0 then
			failureLogsSuppressed += 1
			return
		end
		failureLogsLeft -= 1
		logToPlugin(
			"[Warning] "
				.. "[TrapSpoofer] Patch failed for "
				.. tostring(patchName)
				.. ": "
				.. tostring(err)
		)
	end

	-- MeshPart replacements go through CreateMeshPartAsync, which is slow and
	-- network bound, so they run in a small bounded pool while the cheap
	-- property patches continue on the main loop.
	local MESH_PATCH_CONCURRENCY = 5
	local meshInFlight = 0

	-- Bounded wait that keeps sending heartbeats so the app watchdog sees progress.
	local MESH_WAIT_LIMIT = 180
	local function waitForMeshSlot(limit: number)
		local started = os.clock()
		local lastBeat = started
		while meshInFlight > limit do
			if isCancelled() or os.clock() - started > MESH_WAIT_LIMIT then
				return false
			end
			if os.clock() - lastBeat >= 2 then
				lastBeat = os.clock()
				postPatchProgress(true, false)
				showApplyProgress()
			end
			task.wait(0.05)
		end
		return true
	end

	local batchOk, batchErr = pcall(function()
		for index, rawPatch in ipairs(patches) do
			if isCancelled() then
				break
			end
			local patch, validationErr = normalizePatch(rawPatch)
			if not patch then
				failed += 1
				local failedId = if type(rawPatch) == "table"
					then rawPatch.token or rawPatch.id or rawPatch.fullName or "unknown"
					else "unknown"
				table.insert(failedPatchesList, failedId)
				logToPlugin("[Warning] [TrapSpoofer] Invalid patch: " .. tostring(validationErr))
			elseif patch.action == "replaceMeshPart" and patch.meshId ~= nil then
				if not waitForMeshSlot(MESH_PATCH_CONCURRENCY - 1) then
					break
				end
				meshInFlight += 1
				task.spawn(function()
					local runOk, patchOk, err = pcall(runPatchWithRetry, patch)
					if runOk then
						recordPatchOutcome(patch, patchOk, err)
					else
						recordPatchOutcome(patch, false, patchOk)
					end
					meshInFlight -= 1
				end)
			else
				local patchOk, err = runPatchWithRetry(patch)
				recordPatchOutcome(patch, patchOk, err)
			end

			local now = os.clock()
			if index == totalPatches then
				postPatchProgress(false, true)
			elseif (now - lastProgressPost) >= 0.5 then
				lastProgressPost = now
				postPatchProgress(false, false)
			end

			patchesSinceYield += 1
			if
				(patchesSinceYield >= currentBatchSize or (now - frameStart) >= frameBudget)
				and index < totalPatches
			then
				setPluginGuiStatus(
					string.format("Applying replacements (%d/%d)...", index, totalPatches),
					true
				)
				showApplyProgress()
				task.wait()
				-- The budget starts after the yield, so the wait itself never counts
				-- against the next frame's work.
				frameStart = os.clock()
				patchesSinceYield = 0
			end
		end
	end)

	-- Always wait for in-flight MeshPart replacements before committing the
	-- ChangeHistory recording, even if the loop itself errored.
	if meshInFlight > 0 then
		setPluginGuiStatus(
			string.format("Finishing %d MeshPart replacement(s)...", meshInFlight),
			true
		)
		if not waitForMeshSlot(0) and not isCancelled() then
			logToPlugin("[Warning] [TrapSpoofer] MeshPart replacements exceeded the wait limit")
		end
		postPatchProgress(false, true)
	end

	if not batchOk then
		failed = totalPatches - succeeded
		logToPlugin("[Warning] " .. "[TrapSpoofer] Patch batch failed: " .. tostring(batchErr))
	end

	finishPatch()

	while progressInFlight do
		task.wait()
	end

	if patchLogBudget.suppressed > 0 then
		logToPlugin(
			string.format(
				"[TrapSpoofer] %d more replacement(s) applied; per-item lines are skipped for large batches to keep Studio fast",
				patchLogBudget.suppressed
			)
		)
	end
	if failureLogsSuppressed > 0 then
		logToPlugin(
			string.format(
				"[Warning] [TrapSpoofer] %d more replacement(s) failed; the app lists every failure in its results",
				failureLogsSuppressed
			)
		)
	end
	patchLogBudget.remaining = math.huge
	patchLogBudget.suppressed = 0

	local elapsed = os.clock() - startedAt
	logToPlugin(
		string.format(
			"[TrapSpoofer] Targeted replacement complete: %d patches applied, %d failed (%.1fs)",
			succeeded,
			failed,
			elapsed
		)
	)
	if type(finishPluginProgress) == "function" then
		local summary =
			string.format("Last apply: %d applied, %d failed in %.1fs", succeeded, failed, elapsed)
		if cancelled then
			summary ..= " (cancelled by the app)"
		elseif failed > 0 then
			summary ..= " - scan again if objects changed since the last scan"
		end
		finishPluginProgress(summary, failed > 0 and succeeded == 0)
	end

	pcall(function()
		postJson("/patch-results", {
			operationId = operationId,
			failedPatches = failedPatchesList,
			succeeded = succeeded,
			failed = failed,
			total = succeeded + failed,
			cancelled = cancelled or nil,
			meshesSwapped = patchMeshStats.swapped,
			texturesPreserved = patchMeshStats.texturesPreserved,
			texturesLost = patchMeshStats.texturesLost,
		})
	end)

	if succeeded > 0 then
		setPluginGuiStatus("Replacements complete. Waiting for new scan or replacements...")
	else
		setPluginGuiStatus("Waiting for new scan or replacements...")
	end
end
