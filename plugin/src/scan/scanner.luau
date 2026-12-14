local function resolveInstancePath(pathStr: string): Instance?
	local clean = string.gsub(pathStr, "^game%.", "")
	local parts = string.split(clean, ".")
	if #parts == 0 then
		return nil
	end
	local okService, rootObj = pcall(function()
		return game:GetService(parts[1])
	end)
	local current: Instance? = if okService and rootObj then rootObj else (game :: any)[parts[1]]
	if not current then
		return nil
	end
	for i = 2, #parts do
		local okChild, child = pcall(function()
			return current:FindFirstChild(parts[i])
		end)
		if not okChild or not child then
			return nil
		end
		current = child
	end
	return current
end

--!nolint UnknownGlobal
--!nocheck
--!nolint

-- luacheck: ignore
---@diagnostic disable: undefined-global, unused-local, unused-function, lowercase-global

local SCAN_CHUNK_BYTES: number = 500000
local SCAN_MAX_TAGS_PER_OBJECT: number = 100
local SCAN_MAX_TAG_BYTES: number = 100

-- Shared caller so pcall needs no closure per instance.
local function callInstanceMethod(obj: Instance, method: string): any
	return (obj :: any)[method](obj)
end

local function scanAttributeRecords(records: { Record }, obj: Instance)
	local okAttrs, attrs = pcall(callInstanceMethod, obj, "GetAttributes")

	if not okAttrs or type(attrs) ~= "table" or next(attrs) == nil then
		return
	end

	for key, value in pairs(attrs) do
		if type(key) == "string" and key ~= "TrapSpooferClipAssetId" then
			local normalized = contentValueToString(value)
			if normalized then
				if isAssetFormat(value) or stringContainsAssetReference(normalized) then
					addRecord(records, obj, "__Attribute__:" .. key, normalized)
				end
			end
		end
	end
end

local function validScannedTags(tags: any): boolean
	if type(tags) ~= "table" or #tags == 0 or #tags > SCAN_MAX_TAGS_PER_OBJECT then
		return false
	end

	for _, tag in ipairs(tags) do
		if type(tag) ~= "string" or tag == "" or #tag > SCAN_MAX_TAG_BYTES then
			return false
		end
	end

	return true
end

local function scanTagRecords(records: { Record }, obj: Instance)
	local taggedSet = scanPlanState.taggedSet
	if taggedSet and not taggedSet[obj] then
		return
	end

	local okTags, tags = pcall(function()
		return CollectionService:GetTags(obj)
	end)

	if not okTags or not validScannedTags(tags) then
		return
	end

	local hasAssetTag = false
	for _, tag in ipairs(tags) do
		if isAssetFormat(tag) or stringContainsAssetReference(tag) then
			hasAssetTag = true
			break
		end
	end

	if not hasAssetTag then
		return
	end

	local okJson, jsonStr = pcall(function()
		return HttpService:JSONEncode(tags)
	end)

	if okJson and jsonStr then
		addRecord(records, obj, "__Tags__", jsonStr)
	end
end

-- Only called for StringValue/IntValue/NumberValue (decided by the scan plan).
local function scanValueObjectRecord(records: { Record }, obj: Instance)
	local ok, val = pcall(readInstanceProperty, obj, "Value")

	if not ok then
		return
	end

	local normalized = contentValueToString(val)
	if not normalized then
		return
	end

	if isAssetFormat(val) or stringContainsAssetReference(normalized) then
		addRecord(records, obj, "Value", normalized)
	end
end

-- Only called for scripts while the "scripts" scan type is on (decided by the scan plan).
local function scanScriptSourceRecord(records: { Record }, obj: Instance)
	local sourceOk, source = pcall(readInstanceProperty, obj, "Source")
	if not sourceOk then
		local fullName = "Unknown"
		pcall(function()
			fullName = obj:GetFullName()
		end)
		logToPlugin("[Warning] [TrapSpoofer] Could not read source of " .. fullName)
		return
	end
	if not source or source == "" then
		return
	end
	if #source > MAX_SCRIPT_SOURCE_BYTES then
		local fullName = "Unknown"
		pcall(function()
			fullName = obj:GetFullName()
		end)
		logToPlugin("[Warning] [TrapSpoofer] Skipping oversized script source: " .. fullName)
		return
	end
	addRecord(records, obj, "Source", source)
end

local FLUSH_MAX_RETRIES: number = 10
local FLUSH_RETRY_WAIT: number = 1.5

-- Sends one chunk of records, retrying the SAME chunk on failure. Stops
-- retrying if the scan was reset/aborted in the meantime.
local function postRecordBatchOrError(batch: { Record }, generation: number)
	for attempt = 1, FLUSH_MAX_RETRIES do
		if generation ~= scanGeneration then
			error("Scan was reset while sending records", 0)
		end
		if postJson("/scan-records", { records = batch }) then
			return
		end
		if attempt < FLUSH_MAX_RETRIES then
			logToPlugin(
				"[Warning] "
					.. string.format(
						"[TrapSpoofer] Scan chunk send failed (attempt %d/%d), pausing %.1fs before retry...",
						attempt,
						FLUSH_MAX_RETRIES,
						FLUSH_RETRY_WAIT
					)
			)
			task.wait(FLUSH_RETRY_WAIT)
		end
	end
	error("Could not send Studio scan records after " .. FLUSH_MAX_RETRIES .. " attempts", 0)
end

local pendingScanFlush: any = nil

-- Waits for the in-flight chunk (if any) and re-raises its error.
local function awaitPendingScanFlush()
	local pending = pendingScanFlush
	if not pending then
		return
	end
	while not pending.done do
		task.wait()
	end
	pendingScanFlush = nil
	if not pending.ok then
		error(pending.err, 0)
	end
end

-- Hands the buffered records to a background sender so the DFS keeps going
-- while the chunk is in flight. At most one chunk is in flight at a time,
-- which preserves chunk order and bounds memory use.
local function flushScanRecordsPipelined(records: { Record })
	awaitPendingScanFlush()
	if #records == 0 then
		resetPendingRecordBytes()
		return
	end

	local batch = table.clone(records)
	table.clear(records)
	resetPendingRecordBytes()

	local state = { done = false, ok = false, err = nil }
	pendingScanFlush = state
	local generation = scanGeneration
	task.spawn(function()
		local ok, err = pcall(postRecordBatchOrError, batch, generation)
		state.ok = ok
		state.err = err
		state.done = true
	end)
end

-- Used when a new scan starts or a scan fails: lets a leftover chunk finish
-- (so it can't land after the next /scan-start) and drops its result.
local function discardPendingScanFlush()
	local pending = pendingScanFlush
	if pending then
		while not pending.done do
			task.wait()
		end
	end
	pendingScanFlush = nil
end

local function processScannedObject(records: { Record }, obj: Instance)
	local state = scanPlanState
	if state.assetProps ~= ASSET_PROPERTIES or state.stringProps ~= STRING_SCAN_PROPERTIES then
		-- The API dump finished loading mid-scan: rebuild plans from the new data.
		state.plans = {}
		state.assetProps = ASSET_PROPERTIES
		state.stringProps = STRING_SCAN_PROPERTIES
	end
	local className = obj.ClassName
	local plan = state.plans[className] or buildScanPlan(obj, className)
	if plan.skip then
		return
	end

	scanAttributeRecords(records, obj)
	scanTagRecords(records, obj)

	for _, prop in ipairs(plan.special) do
		local ok, value = pcall(readInstanceProperty, obj, prop)
		if ok then
			addRecord(records, obj, prop, value)
		end
	end

	if plan.humanoid then
		local okEmotes, emotes = pcall(callInstanceMethod, obj, "GetEmotes")
		if okEmotes and type(emotes) == "table" and next(emotes) then
			local okJson, jsonStr = pcall(function()
				return HttpService:JSONEncode(emotes)
			end)
			if okJson and jsonStr then
				addRecord(records, obj, "__Emotes__", jsonStr)
			end
		end

		local okAcc, accessories = pcall(callInstanceMethod, obj, "GetAccessories")
		if okAcc and type(accessories) == "table" and #accessories > 0 then
			local okJson, jsonStr = pcall(function()
				return HttpService:JSONEncode(accessories)
			end)
			if okJson and jsonStr then
				addRecord(records, obj, "__Accessories__", jsonStr)
			end
		end
	end

	for _, prop in ipairs(plan.asset) do
		local ok, value = pcall(readInstanceProperty, obj, prop)
		if ok then
			addRecord(records, obj, prop, value)
		end
	end

	for _, prop in ipairs(plan.strings) do
		local ok, value = pcall(readInstanceProperty, obj, prop)
		if ok then
			local normalized = contentValueToString(value)
			if normalized and textHasAssetReference(normalized) then
				addRecord(records, obj, prop, normalized)
			end
		end
	end

	if plan.valueObject then
		scanValueObjectRecord(records, obj)
	end
	if plan.script then
		scanScriptSourceRecord(records, obj)
	end

	-- Text, Image, Name...: a property the class lacks fails once, then is skipped
	-- for the rest of the scan instead of raising an error on every instance.
	local missing = plan.missing
	for _, prop in ipairs(state.embedded) do
		if not missing[prop] then
			local ok, value = pcall(readInstanceProperty, obj, prop)
			if ok then
				local normalized = contentValueToString(value)
				if normalized and textHasAssetReference(normalized) then
					addRecord(records, obj, prop, normalized)
				end
			elseif type(value) == "string" and string.find(value, "valid member", 1, true) then
				missing[prop] = true
			end
		end
	end
end

local function scanAssets(): ()
	ACTIVE_SCAN_ID = ACTIVE_SCAN_ID or HttpService:GenerateGUID(false)
	local bundledAssetClasses = countBundledClasses(ASSET_PROPERTIES)
	local bundledStringClasses = countBundledClasses(STRING_SCAN_PROPERTIES)

	if bundledAssetClasses == 0 then
		logToPlugin(
			"[Warning] [TrapSpoofer] No API dump loaded (ASSET_PROPERTIES is empty). Fallback data was not shipped or fetch failed."
		)
	else
		logToPlugin(
			string.format(
				"[TrapSpoofer] Using bundled API dump (%d asset classes, %d string-scan classes)",
				bundledAssetClasses,
				bundledStringClasses
			)
		)
	end

	local placeId = 0
	pcall(function()
		placeId = game.PlaceId
	end)

	local placeName = nil
	pcall(function()
		if game.Name and game.Name ~= "" then
			placeName = game.Name
		end
	end)

	-- A chunk left over from a previous (failed) scan must not land after the
	-- new /scan-start.
	discardPendingScanFlush()

	if not postJson("/scan-start", { placeId = placeId, placeName = placeName }) then
		pcall(function()
			postJson("/scan-abort", {})
		end)
		error("The desktop app rejected this scan. Check the selected Studio window.")
	end

	resetObjectRegistry()
	resetScanRecordState()
	resetScanPlans(true)

	local records: { Record } = {}
	local captured = 0
	local processed = 0
	local scanStartedAt = os.clock()
	local lastYieldTime = scanStartedAt
	local lastProgressTime = 0
	local progressInFlight = false
	local hasProgressUi = type(setPluginProgress) == "function"

	-- fullName: known full name of a root; exact=false means paths below it
	-- cannot be derived and GetFullName is used instead.
	local roots: { { obj: Instance, service: string, fullName: string?, exact: boolean } } = {}

	local function addServiceRoots()
		for _, serviceName in ipairs(SERVICES_TO_SCAN) do
			local ok, service = pcall(function()
				return game:GetService(serviceName)
			end)
			if ok and service then
				table.insert(roots, { obj = service, service = serviceName, exact = true })
			end
		end
	end

	if activeScanPath and activeScanPath ~= "" then
		local targetObj = resolveInstancePath(activeScanPath)
		if targetObj then
			local fullPath = "Unknown"
			local okPath = pcall(function()
				fullPath = targetObj:GetFullName()
			end)
			logToPlugin("[TrapSpoofer] Scanning targeted path: " .. fullPath)
			table.insert(roots, {
				obj = targetObj,
				service = fullPath,
				fullName = if okPath then fullPath else nil,
				exact = okPath,
			})
		else
			logToPlugin(
				"[Warning] [TrapSpoofer] Target path not found: "
					.. tostring(activeScanPath)
					.. ", scanning all services."
			)
			addServiceRoots()
		end
		activeScanPath = nil
	else
		addServiceRoots()
	end

	-- Depth-first walk over two parallel arrays (no table per instance).
	-- stackPath holds the parent's full name, true for a root, or false when
	-- the path is unknown.
	local stackObj: { Instance } = {}
	local stackPath: { any } = {}

	for _, root in ipairs(roots) do
		local currentService = root.service
		local rootFullName = root.fullName
		local top = 1
		stackObj[1] = root.obj
		stackPath[1] = root.exact

		while top > 0 do
			local obj = stackObj[top]
			local parentPath = stackPath[top]
			stackObj[top] = nil
			stackPath[top] = nil
			top -= 1

			if parentPath == false then
				setScanCurrentObject(nil, nil, nil)
			elseif parentPath == true then
				setScanCurrentObject(obj, nil, rootFullName)
			else
				setScanCurrentObject(obj, parentPath, nil)
			end

			processed += 1
			processScannedObject(records, obj)

			if #records >= SEND_CHUNK_SIZE or getPendingRecordBytes() >= SCAN_CHUNK_BYTES then
				captured += #records
				flushScanRecordsPipelined(records)
			end

			local now = os.clock()
			if now - lastProgressTime >= 0.25 and not progressInFlight then
				-- Fire-and-forget: progress must never stall the DFS.
				progressInFlight = true
				local payload = {
					scanning = true,
					current_service = currentService,
					scanned = processed,
				}
				task.spawn(function()
					pcall(postJson, "/scan-progress", payload)
					progressInFlight = false
				end)
				lastProgressTime = now
				if hasProgressUi then
					setPluginProgress("scan", processed, nil, currentService)
				end
			end

			if now - lastYieldTime >= 0.025 then
				task.wait(0)
				lastYieldTime = os.clock()
			end

			local ok, children = pcall(callInstanceMethod, obj, "GetChildren")
			if ok and type(children) == "table" then
				local count = #children
				if count > 0 then
					local childPath = if parentPath ~= false
						then getScanCurrentFullName(obj)
						else nil
					local childEntry = if childPath ~= nil then childPath else false
					for i = count, 1, -1 do
						top += 1
						stackObj[top] = children[i]
						stackPath[top] = childEntry
					end
				end
			end
		end
	end

	setScanCurrentObject(nil, nil, nil)
	scanPlanState.taggedSet = nil

	captured += #records
	flushScanRecordsPipelined(records)
	awaitPendingScanFlush()

	-- Make sure no late "scanning" progress update lands after completion.
	while progressInFlight do
		task.wait()
	end

	local completeOk, response = postJson("/scan-complete", {})
	if not completeOk then
		error("Could not finalize Studio scan")
	end

	local totals = response and response.totals or {}

	if response and response.recordsTruncated then
		local truncatedCount = tonumber(response.truncatedCount) or 0
		local keepCount = tonumber(response.keptCount) or 0
		if truncatedCount > 0 then
			logToPlugin(
				"[Warning] "
					.. string.format(
						"[TrapSpoofer] Scan hit the server record limit: %d records kept, %d dropped. Very large places may miss some assets - try splitting into separate places or filtering to specific services.",
						keepCount,
						truncatedCount
					)
			)
		else
			logToPlugin(
				"[Warning] "
					.. "[TrapSpoofer] Scan hit the server record limit - some assets may be missing. Try splitting very large places or contact support."
			)
		end
	end

	local elapsed = os.clock() - scanStartedAt
	logToPlugin(
		string.format(
			"[TrapSpoofer] Scan complete: %d records captured, %d animations, %d sounds, %d images, %d meshes, %d script refs",
			captured,
			tonumber(totals.animations) or 0,
			tonumber(totals.sounds) or 0,
			tonumber(totals.images) or 0,
			tonumber(totals.meshes) or 0,
			tonumber(totals.scriptRefs) or 0
		)
	)
	logToPlugin(
		string.format(
			"[TrapSpoofer] Scanned %d instances in %.1fs (%d/s)",
			processed,
			elapsed,
			math.floor(processed / math.max(elapsed, 0.001))
		)
	)
	if type(finishPluginProgress) == "function" then
		finishPluginProgress(
			string.format(
				"Last scan: %d instances in %.1fs - %d animations, %d sounds, %d images, %d meshes",
				processed,
				elapsed,
				tonumber(totals.animations) or 0,
				tonumber(totals.sounds) or 0,
				tonumber(totals.images) or 0,
				tonumber(totals.meshes) or 0
			),
			false
		)
	end
	if autoReplaceEnabled then
		table.clear(records)
		setPluginGuiStatus("Waiting for new scan or replacements...")
	end
end

local function scan(): ()
	if scanRunning then
		logToPlugin("[Warning] Scan already running")
		return
	end

	if patchRunning then
		logToPlugin("[Warning] Patch already running, cannot scan")
		return
	end
	if manualReplaceRunning then
		logToPlugin("[Warning] Manual replacement already running, cannot scan")
		return
	end

	scanRunning = true
	local ok, err = pcall(scanAssets)
	scanRunning = false

	if not ok then
		setScanCurrentObject(nil, nil, nil)
		scanPlanState.taggedSet = nil
		resetObjectRegistry()
		resetScanRecordState()
		-- The registry reset stops the background sender's retries; let an
		-- in-flight chunk settle so it can't arrive after the abort.
		discardPendingScanFlush()
		pcall(function()
			postJson("/scan-abort", {})
		end)
		logToPlugin("[Warning] " .. "[TrapSpoofer] Scan failed: " .. tostring(err))
		setPluginGuiStatus("Scan Failed. Waiting for scan or replacements...")
		if type(finishPluginProgress) == "function" then
			finishPluginProgress(
				"Scan failed: "
					.. tostring(err)
					.. ". Check the app is open and this window is selected, then scan again.",
				true
			)
		end
	end
	ACTIVE_SCAN_ID = nil
end
