-- In Studio Edit mode, fill in both IDs and paste this file into the Command Bar.
-- Compare asymmetric details on a v4.x pair, then a v2/v3 control. Both should face the same way.
local ORIGINAL_ID = ""
local PUBLISHED_ID = ""

local RunService = game:GetService("RunService")
local AssetService = game:GetService("AssetService")
assert(RunService:IsStudio() and RunService:IsEdit(), "Run in Studio Edit mode")
assert(ORIGINAL_ID:match("^[1-9]%d*$"), "Set ORIGINAL_ID to a numeric mesh ID")
assert(PUBLISHED_ID:match("^[1-9]%d*$"), "Set PUBLISHED_ID to a numeric mesh ID")
assert(ORIGINAL_ID ~= PUBLISHED_ID, "Use two different mesh IDs")

local gui = Instance.new("ScreenGui")
gui.Name = "TrapSpooferMeshOrientation"
gui.DisplayOrder = 100

local panel = Instance.new("Frame")
panel.AnchorPoint = Vector2.new(0.5, 0.5)
panel.Position = UDim2.fromScale(0.5, 0.5)
panel.Size = UDim2.fromScale(0.95, 0.7)
panel.Parent = gui
local aspect = Instance.new("UIAspectRatioConstraint")
aspect.AspectRatio = 2
aspect.Parent = panel

local camera = Instance.new("Camera")
camera.FieldOfView = 35
camera.Parent = panel

local function preview(id: string, title: string, x: number, size: Vector3?): Vector3
	local source = AssetService:CreateMeshPartAsync(Content.fromUri("rbxassetid://" .. id), {
		RenderFidelity = Enum.RenderFidelity.Precise,
	})
	source.Parent = gui
	assert(source.MeshSize.Magnitude > 0, "Empty mesh " .. id)

	local view = Instance.new("ViewportFrame")
	view.Size = UDim2.fromScale(0.5, 1)
	view.Position = UDim2.fromScale(x, 0)
	view.BackgroundColor3 = Color3.fromRGB(40, 44, 52)
	view.LightDirection = Vector3.new(1, -1, 1)
	view.CurrentCamera = camera
	view.Parent = panel

	local part = Instance.new("MeshPart")
	part.Parent = view
	part:ApplyMesh(source)
	part.TextureID = ""
	part.Anchored = true
	part.CFrame = CFrame.identity
	part.Size = size or source.MeshSize.Unit * 8
	source:Destroy()

	local label = Instance.new("TextLabel")
	label.Size = UDim2.new(0.5, 0, 0, 28)
	label.Position = UDim2.new(x, 0, 0, -28)
	label.Text = title .. "  " .. id
	label.Parent = panel
	return part.Size
end

local ok, err = pcall(function()
	local size = preview(ORIGINAL_ID, "Original", 0)
	preview(PUBLISHED_ID, "Published", 0.5, size)
	local distance = size.Z / 2
		+ 0.6 * math.max(size.X, size.Y) / math.tan(math.rad(camera.FieldOfView / 2))
	camera.CFrame = CFrame.lookAt(Vector3.new(0, 0, -distance), Vector3.zero)

	local close = Instance.new("TextButton")
	close.Size = UDim2.new(1, 0, 0, 32)
	close.Position = UDim2.fromScale(0, 1)
	close.Text = "Front view (-Z)   |   Click here to close"
	close.Parent = panel
	close.MouseButton1Click:Connect(function()
		gui:Destroy()
	end)
	assert(RunService:IsEdit(), "Studio left Edit mode while loading meshes")
	gui.Parent = game:GetService("CoreGui")
end)
if not ok then
	gui:Destroy()
	error("Mesh orientation preview failed: " .. tostring(err))
end

task.delay(120, function()
	if gui.Parent then
		gui:Destroy()
	end
end)
