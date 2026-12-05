-- SaltLink: Salt's Studio plugin.
--
-- Salt installs this file when Studio starts (Settings > Studio Link) and
-- rewrites it when it changes, so edits here don't last. It long-polls
-- Salt's Studio Link on 127.0.0.1 for commands from AI tools and the
-- Blender add-on, runs them, and sends the results with its next poll.

local PORT = __SALT_PORT__
local TOKEN = "__SALT_TOKEN__"
local VERSION = "__SALT_VERSION__"
local URL = "http://127.0.0.1:" .. PORT .. "/plugin/poll"

local HttpService = game:GetService("HttpService")
local RunService = game:GetService("RunService")
local ChangeHistoryService = game:GetService("ChangeHistoryService")
local CollectionService = game:GetService("CollectionService")
local AssetService = game:GetService("AssetService")
local LogService = game:GetService("LogService")

local ROLE = if RunService:IsEdit() then "edit" elseif RunService:IsServer() then "server" else "client"
local INSTANCE = HttpService:GenerateGUID(false)
local TAG = "SaltBlender"
local ID_ATTR = "SaltBlenderId"

-- Studio limits HttpService requests per minute; stay well under it.
local MIN_GAP = 0.15
local MAX_PER_MINUTE = 400

local running = true
local recent = {} -- request times within the last minute

local function log(msg)
	print("SaltLink: " .. msg)
end

--------------------------------------------------------------------------
-- Values to and from JSON

local function round(n, step)
	return math.round(n / step) * step
end

local serialize

local function serializeTable(t, depth, seen)
	if seen[t] then
		return "<cycle>"
	end
	if depth > 6 then
		return "<table>"
	end
	seen[t] = true
	local n = #t
	local count = 0
	for _ in t do
		count += 1
		if count > 2000 then
			break
		end
	end
	local out = {}
	if n > 0 and n == count then
		for i = 1, math.min(n, 2000) do
			out[i] = serialize(t[i], depth + 1, seen)
		end
	else
		local i = 0
		for k, v in t do
			i += 1
			if i > 2000 then
				out["…"] = "truncated"
				break
			end
			out[tostring(k)] = serialize(v, depth + 1, seen)
		end
	end
	seen[t] = nil
	return out
end

function serialize(v, depth, seen)
	depth = depth or 0
	seen = seen or {}
	local t = typeof(v)
	if t == "nil" then
		return "nil"
	elseif t == "number" then
		if v ~= v or v == math.huge or v == -math.huge then
			return tostring(v)
		end
		return v
	elseif t == "string" or t == "boolean" then
		return v
	elseif t == "Instance" then
		return v:GetFullName()
	elseif t == "Vector3" then
		return { round(v.X, 1e-4), round(v.Y, 1e-4), round(v.Z, 1e-4) }
	elseif t == "Vector2" then
		return { round(v.X, 1e-4), round(v.Y, 1e-4) }
	elseif t == "CFrame" then
		local c = { v:GetComponents() }
		for i, x in c do
			c[i] = round(x, 1e-5)
		end
		return c
	elseif t == "Color3" then
		return { round(v.R, 1e-4), round(v.G, 1e-4), round(v.B, 1e-4) }
	elseif t == "BrickColor" then
		return v.Name
	elseif t == "UDim2" then
		return { v.X.Scale, v.X.Offset, v.Y.Scale, v.Y.Offset }
	elseif t == "UDim" then
		return { v.Scale, v.Offset }
	elseif t == "EnumItem" then
		return tostring(v)
	elseif t == "table" then
		return serializeTable(v, depth, seen)
	end
	return tostring(v)
end

-- Finds an instance by dotted path from game ("Workspace.Map.Part",
-- "game.Workspace"). Names containing dots are matched too.
local function resolve(path)
	if path == nil or path == "" or path == "game" then
		return game
	end
	if typeof(path) ~= "string" then
		error("path must be a string")
	end
	local segs = string.split(path, ".")
	local i = 1
	if segs[1] == "game" then
		i = 2
	end
	local node = game
	while i <= #segs do
		local found, nexti = nil, nil
		for j = i, #segs do
			local name = table.concat(segs, ".", i, j)
			local child = node:FindFirstChild(name)
			if child == nil and node == game then
				local ok, svc = pcall(game.GetService, game, name)
				if ok then
					child = svc
				end
			end
			if child then
				found, nexti = child, j + 1
				break
			end
		end
		if not found then
			error(("%s has no child %q (path %s)"):format(node:GetFullName(), segs[i], path))
		end
		node, i = found, nexti
	end
	return node
end

local function color3(v)
	if typeof(v) == "string" then
		if string.sub(v, 1, 1) == "#" then
			return Color3.fromHex(v)
		end
		return BrickColor.new(v).Color
	end
	if typeof(v) == "table" then
		local r, g, b = v[1] or v.r or v.R, v[2] or v.g or v.G, v[3] or v.b or v.B
		if r and g and b then
			if r > 1 or g > 1 or b > 1 then
				return Color3.fromRGB(r, g, b)
			end
			return Color3.new(r, g, b)
		end
	end
	error("expected a color: [r, g, b] or \"#rrggbb\"")
end

local function vector3(v)
	if typeof(v) == "table" then
		local x, y, z = v[1] or v.x or v.X, v[2] or v.y or v.Y, v[3] or v.z or v.Z
		if x and y and z then
			return Vector3.new(x, y, z)
		end
	elseif typeof(v) == "number" then
		return Vector3.new(v, v, v)
	end
	error("expected [x, y, z]")
end

-- Converts a JSON value to the type of the property's current value.
local function toValue(current, v)
	local t = typeof(current)
	if t == "Vector3" then
		return vector3(v)
	elseif t == "Vector2" then
		return Vector2.new(v[1] or v.x or v.X, v[2] or v.y or v.Y)
	elseif t == "Color3" then
		return color3(v)
	elseif t == "BrickColor" then
		return BrickColor.new(v)
	elseif t == "CFrame" then
		if typeof(v) == "table" and #v == 12 then
			return CFrame.new(table.unpack(v))
		elseif typeof(v) == "table" and #v == 3 then
			return CFrame.new(v[1], v[2], v[3])
		elseif typeof(v) == "table" and v.position then
			local p = vector3(v.position)
			if v.lookAt then
				return CFrame.lookAt(p, vector3(v.lookAt))
			end
			return CFrame.new(p)
		end
		error("expected a CFrame: [x, y, z], 12 numbers, or {position, lookAt}")
	elseif t == "UDim2" then
		return UDim2.new(v[1], v[2], v[3], v[4])
	elseif t == "UDim" then
		return UDim.new(v[1], v[2])
	elseif t == "EnumItem" then
		local name = string.match(tostring(v), "([^%.]+)$")
		local item = current.EnumType:FromName(name)
		if not item then
			error(("%s has no item %s"):format(tostring(current.EnumType), tostring(v)))
		end
		return item
	elseif t == "NumberRange" then
		return if typeof(v) == "table" then NumberRange.new(v[1], v[2] or v[1]) else NumberRange.new(v)
	elseif t == "Instance" or (t == "nil" and typeof(v) == "string") then
		if v == nil or v == "" then
			return nil
		end
		return resolve(v)
	end
	return v
end

local function setProps(inst, props)
	if props == nil then
		return
	end
	for k, v in props do
		if k ~= "Parent" then
			local ok, cur = pcall(function()
				return inst[k]
			end)
			if not ok then
				error(("%s has no property %s"):format(inst.ClassName, k))
			end
			inst[k] = toValue(cur, v)
		end
	end
end

--------------------------------------------------------------------------
-- Undo steps

local function recorded(name, fn)
	local rec = nil
	if ROLE == "edit" then
		rec = ChangeHistoryService:TryBeginRecording(name, name)
	end
	local ok, result = xpcall(fn, function(e)
		return debug.traceback(tostring(e), 2)
	end)
	if rec then
		ChangeHistoryService:FinishRecording(
			rec,
			if ok then Enum.FinishRecordingOperation.Commit else Enum.FinishRecordingOperation.Cancel
		)
	end
	if not ok then
		error(result, 0)
	end
	return result
end

--------------------------------------------------------------------------
-- run

local runs = 0

local function cleanTrace(trace, moduleName)
	-- "SaltRun3:12: msg" reads better as "line 12: msg".
	trace = string.gsub(trace, "[%w%.]*" .. moduleName .. ":(%d+)", "line %1")
	return trace
end

local function runCode(cmd)
	runs += 1
	local name = "SaltRun" .. runs
	local printed = {}
	local function capture(prefix)
		return function(...)
			local parts = table.pack(...)
			for i = 1, parts.n do
				parts[i] = tostring(parts[i])
			end
			local line = prefix .. table.concat(parts, " ", 1, parts.n)
			if #printed < 1000 then
				table.insert(printed, line)
			end
		end
	end
	local module = Instance.new("ModuleScript")
	module.Name = name
	-- On the first line, so error line numbers match the code sent.
	module.Source = "return function(print, warn) " .. cmd.code .. "\nend"

	-- A syntax error only says "Requested module experienced an error
	-- while loading"; the real message goes to the Output.
	local loadErrors = {}
	local conn = LogService.MessageOut:Connect(function(msg, kind)
		if kind == Enum.MessageType.MessageError and string.find(msg, name, 1, true) then
			table.insert(loadErrors, cleanTrace(msg, name))
		end
	end)
	local ok, fn = pcall(require, module)
	task.wait() -- let the Output message arrive
	conn:Disconnect()
	if not ok then
		module:Destroy()
		local detail = if #loadErrors > 0 then table.concat(loadErrors, "\n") else tostring(fn)
		error("could not compile: " .. detail, 0)
	end
	if typeof(fn) ~= "function" then
		module:Destroy()
		error("could not compile the code", 0)
	end

	local packed = recorded("Salt: run code", function()
		return table.pack(fn(capture(""), capture("[warn] ")))
	end)
	module:Destroy()
	local returned
	if packed.n == 1 then
		returned = serialize(packed[1])
	elseif packed.n > 1 then
		returned = {}
		for i = 1, packed.n do
			returned[i] = serialize(packed[i])
		end
	end
	return { returned = returned, printed = printed }
end

--------------------------------------------------------------------------
-- query

local function query(cmd)
	local root = resolve(cmd.root)
	local limit = cmd.limit or 200
	local maxDepth = cmd.depth
	local nameSub, namePat = nil, nil
	if cmd.name then
		if string.sub(cmd.name, 1, 1) == "^" then
			namePat = cmd.name
		else
			nameSub = string.lower(cmd.name)
		end
	end
	local matches, total = {}, 0
	local function matches_filters(inst)
		if cmd.class and not inst:IsA(cmd.class) then
			return false
		end
		if nameSub and not string.find(string.lower(inst.Name), nameSub, 1, true) then
			return false
		end
		if namePat and not string.find(inst.Name, namePat) then
			return false
		end
		if cmd.tag and not inst:HasTag(cmd.tag) then
			return false
		end
		return true
	end
	local function visit(inst, depth)
		-- Some of Studio's own instances can't be read by plugins.
		local okm, match = pcall(matches_filters, inst)
		if okm and match and inst ~= root then
			total += 1
			if #matches < limit then
				local entry = { path = inst:GetFullName(), class = inst.ClassName, name = inst.Name }
				if cmd.properties then
					local props = {}
					for _, p in cmd.properties do
						local okp, v = pcall(function()
							return inst[p]
						end)
						props[p] = if okp then serialize(v) else "<no such property>"
					end
					entry.properties = props
				end
				table.insert(matches, entry)
			end
		end
		if maxDepth and depth >= maxDepth then
			return
		end
		local ok, children = pcall(inst.GetChildren, inst)
		if ok then
			for _, c in children do
				visit(c, depth + 1)
			end
		end
	end
	visit(root, 0)
	return { matches = matches, total = total, truncated = total > #matches }
end

--------------------------------------------------------------------------
-- apply

local function attrValue(v)
	if typeof(v) == "table" and #v == 3 then
		return Vector3.new(v[1], v[2], v[3])
	end
	return v
end

local function apply(cmd)
	local done = {}
	recorded("Salt: " .. (cmd.name or "edit"), function()
		for i, op in cmd.ops do
			local ok, err = pcall(function()
				local kind = op.op
				if kind == "set" then
					local inst = resolve(op.path)
					setProps(inst, op.props)
					table.insert(done, { op = "set", path = inst:GetFullName() })
				elseif kind == "create" then
					local inst = Instance.new(op.class)
					if op.name then
						inst.Name = op.name
					end
					setProps(inst, op.props)
					inst.Parent = resolve(op.parent or "Workspace")
					table.insert(done, { op = "create", path = inst:GetFullName() })
				elseif kind == "delete" then
					local inst = resolve(op.path)
					local path = inst:GetFullName()
					inst.Parent = nil -- undoable, unlike Destroy
					table.insert(done, { op = "delete", path = path })
				elseif kind == "move" then
					local inst = resolve(op.path)
					inst.Parent = resolve(op.parent)
					table.insert(done, { op = "move", path = inst:GetFullName() })
				elseif kind == "tag" or kind == "untag" then
					local inst = resolve(op.path)
					if kind == "tag" then
						inst:AddTag(op.tag)
					else
						inst:RemoveTag(op.tag)
					end
					table.insert(done, { op = kind, path = inst:GetFullName(), tag = op.tag })
				elseif kind == "attr" then
					local inst = resolve(op.path)
					inst:SetAttribute(op.name, attrValue(op.value))
					table.insert(done, { op = "attr", path = inst:GetFullName(), name = op.name })
				else
					error("unknown op " .. tostring(kind))
				end
			end)
			if not ok then
				-- All or nothing: the recording is cancelled, undoing the
				-- ops before this one.
				error(("op %d (%s): %s"):format(i, tostring(op.op), tostring(err)), 0)
			end
		end
	end)
	return { applied = done }
end

--------------------------------------------------------------------------
-- playtests

local testing = false

local function playtest(cmd)
	if ROLE ~= "edit" then
		error("playtests start from the edit DataModel", 0)
	end
	if testing then
		error("a playtest is already running", 0)
	end
	local StudioTestService = game:GetService("StudioTestService")
	local method = if cmd.mode == "run" then "ExecuteRunModeAsync" else "ExecutePlayModeAsync"
	testing = true
	task.spawn(function()
		local ok, err = pcall(StudioTestService[method], StudioTestService, {})
		testing = false
		if not ok then
			warn("SaltLink: playtest: " .. tostring(err))
		end
	end)
	return { started = cmd.mode or "play" }
end

local function endTest()
	local StudioTestService = game:GetService("StudioTestService")
	-- EndTest refuses nil; the value goes back to whoever started the test.
	StudioTestService:EndTest({ by = "Salt" })
	return "ended"
end

--------------------------------------------------------------------------
-- Playtest clients
--
-- Studio lets only the server make HTTP requests, so during Play the
-- client's plugin can't reach Salt. The server's plugin makes a
-- RemoteFunction in the playtest's copy of the place (never the edited
-- place) and passes client commands through it.

local RELAY = "SaltLinkRelay"

local function relayRemote()
	local rs = game:GetService("ReplicatedStorage")
	local remote = rs:FindFirstChild(RELAY)
	if not remote then
		remote = Instance.new("RemoteFunction")
		remote.Name = RELAY
		remote.Archivable = false
		remote.Parent = rs
	end
	return remote
end

local function relayClient(cmd)
	if ROLE ~= "server" then
		error("client commands go through the playtest server", 0)
	end
	local player = game:GetService("Players"):GetPlayers()[1]
	if not player then
		error("No playtest client is running (Run mode has no client; use Play).", 0)
	end
	local remote = relayRemote()
	local done, reply = false, nil
	task.spawn(function()
		local ok, res = pcall(remote.InvokeClient, remote, player, cmd.cmd)
		reply = if ok then res else { ok = false, error = "the client didn't answer: " .. tostring(res) }
		done = true
	end)
	local deadline = os.clock() + 300
	while not done do
		if os.clock() > deadline or not player.Parent then
			error("the playtest client stopped answering", 0)
		end
		task.wait(0.05)
	end
	if typeof(reply) ~= "table" then
		error("the playtest client's SaltLink didn't answer", 0)
	end
	if not reply.ok then
		error(reply.error or "failed on the client", 0)
	end
	return reply.value
end

--------------------------------------------------------------------------
-- Meshes from Blender and files

local meshes = {} -- key -> state
local uploadedImages = {} -- texture hash -> image asset id

local B64 = {}
do
	local alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
	for i = 1, 64 do
		B64[string.byte(alphabet, i)] = i - 1
	end
end

local function decodeBase64(s, n)
	local buf = buffer.create(n)
	local o = 0
	for i = 1, #s, 4 do
		local a, b, c, d = string.byte(s, i, i + 3)
		local x = bit32.bor(
			bit32.lshift(B64[a] or 0, 18),
			bit32.lshift(B64[b] or 0, 12),
			bit32.lshift(B64[c] or 0, 6),
			B64[d] or 0
		)
		if o < n then
			buffer.writeu8(buf, o, bit32.rshift(x, 16))
		end
		if o + 1 < n then
			buffer.writeu8(buf, o + 1, bit32.band(bit32.rshift(x, 8), 255))
		end
		if o + 2 < n then
			buffer.writeu8(buf, o + 2, bit32.band(x, 255))
		end
		o += 3
	end
	return buf
end

local function folder()
	local f = workspace:FindFirstChild("Blender")
	if not f then
		f = Instance.new("Folder")
		f.Name = "Blender"
		f.Parent = workspace
	end
	return f
end

local function findPart(key)
	for _, p in CollectionService:GetTagged(TAG) do
		if p:GetAttribute(ID_ATTR) == key and p:IsDescendantOf(workspace) then
			return p
		end
	end
	return nil
end

local function buildMesh(cmd)
	local em = AssetService:CreateEditableMesh()
	local v, t, ni = cmd.v, cmd.t, cmd.ni
	local vids = table.create(#v // 3)
	for i = 1, #v, 3 do
		vids[(i + 2) // 3] = em:AddVertex(Vector3.new(v[i], v[i + 1], v[i + 2]))
	end
	local nids = table.create(cmd.nc)
	for i = 1, cmd.nc do
		nids[i] = em:AddNormal() -- computed by Studio, and kept up to date
	end
	local uvids, u, ui = nil, cmd.u, cmd.ui
	if u then
		uvids = table.create(#u // 2)
		for i = 1, #u, 2 do
			uvids[(i + 1) // 2] = em:AddUV(Vector2.new(u[i], u[i + 1]))
		end
	end
	local cids, c, ci = nil, cmd.c, cmd.ci
	if c then
		cids = table.create(#c // 4)
		for i = 1, #c, 4 do
			cids[(i + 3) // 4] = em:AddColor(Color3.new(c[i], c[i + 1], c[i + 2]), c[i + 3])
		end
	end
	for f = 0, #t // 3 - 1 do
		local k = f * 3
		local fid = em:AddTriangle(vids[t[k + 1] + 1], vids[t[k + 2] + 1], vids[t[k + 3] + 1])
		em:SetFaceNormals(fid, { nids[ni[k + 1] + 1], nids[ni[k + 2] + 1], nids[ni[k + 3] + 1] })
		if uvids then
			em:SetFaceUVs(fid, { uvids[ui[k + 1] + 1], uvids[ui[k + 2] + 1], uvids[ui[k + 3] + 1] })
		end
		if cids then
			em:SetFaceColors(fid, { cids[ci[k + 1] + 1], cids[ci[k + 2] + 1], cids[ci[k + 3] + 1] })
		end
	end
	return em, vids
end

local function meshPartFrom(content, fidelity)
	local ok, part = pcall(AssetService.CreateMeshPartAsync, AssetService, content, { CollisionFidelity = fidelity })
	if not ok then
		part = AssetService:CreateMeshPartAsync(content)
	end
	return part
end

local function vec(a)
	return Vector3.new(a[1], a[2], a[3])
end

local function place(part, cmd)
	part.CFrame = CFrame.new(table.unpack(cmd.cf))
	part.PivotOffset = CFrame.new(vec(cmd.pivot))
	if cmd.color and not cmd.c then
		part.Color = Color3.new(cmd.color[1], cmd.color[2], cmd.color[3])
	elseif cmd.c then
		part.Color = Color3.new(1, 1, 1) -- vertex colors carry the color
	end
end

-- Applies the EditableMesh to the part: geometry for collisions, size.
local function reapply(state)
	if not state.em or not state.part or not state.part.Parent then
		return
	end
	local fresh = meshPartFrom(Content.fromObject(state.em), Enum.CollisionFidelity.Box)
	state.part:ApplyMesh(fresh)
	state.part.Size = fresh.Size
	fresh:Destroy()
	state.appliedAt = os.clock()
	state.dirty = false
end

local function setTexture(state, cmd, result)
	if cmd.tex_removed then
		if state.image then
			state.image:Destroy()
			state.image = nil
		end
		state.texHash = nil
		if not pcall(function()
			state.part.TextureContent = Content.none
		end) then
			state.part.TextureID = ""
		end
		return
	end
	local tex = cmd.tex
	if not tex then
		return
	end
	if tex.data then
		local img = AssetService:CreateEditableImage({ Size = Vector2.new(tex.w, tex.h) })
		img:WritePixelsBuffer(Vector2.zero, Vector2.new(tex.w, tex.h), decodeBase64(tex.data, tex.w * tex.h * 4))
		if state.image then
			state.image:Destroy()
		end
		state.image = img
		state.texHash = tex.hash
		state.part.TextureContent = Content.fromObject(img)
	elseif tex.hash ~= state.texHash then
		result.need_texture = true
	end
end

local function upload(object, kind, name)
	local StudioService = game:GetService("StudioService")
	local ok, res, idOrErr = pcall(AssetService.CreateAssetAsync, AssetService, object, kind, {
		CreatorId = StudioService:GetUserId(),
		CreatorType = Enum.AssetCreatorType.User,
		Name = name,
		Description = "Imported by Salt",
	})
	if not ok then
		local msg = tostring(res)
		if string.find(msg, "not available yet", 1, true) then
			msg ..= ". Turn on the CreateAssetAsync beta (Lua Asset Creation) in Studio's File > Beta Features, then restart Studio."
		elseif string.find(msg, "does not support Mesh upload", 1, true) then
			msg ..= ". Roblox hasn't enabled mesh uploads from plugins for this account yet; keep the preview, or import the file with Studio's 3D Importer."
		end
		error("upload failed: " .. msg, 0)
	end
	if res ~= Enum.CreateAssetResult.Success then
		error(("upload failed: %s %s"):format(tostring(res), tostring(idOrErr)), 0)
	end
	return idOrErr
end

local function commit(state, cmd, result)
	local id = cmd.asset_id
	if not id then
		id = upload(state.em, Enum.AssetType.Mesh, cmd.name)
	end
	local saved = meshPartFrom(Content.fromUri("rbxassetid://" .. id), Enum.CollisionFidelity.Default)
	state.part:ApplyMesh(saved)
	state.part.Size = saved.Size
	saved:Destroy()
	if state.image and state.texHash then
		local img = uploadedImages[state.texHash]
		if not img then
			img = upload(state.image, Enum.AssetType.Image, cmd.name .. " texture")
			uploadedImages[state.texHash] = img
		end
		state.part.TextureID = "rbxassetid://" .. img
		result.texture_id = img
	end
	state.part:SetAttribute("SaltBlenderAsset", id)
	-- Saved now: the preview mesh isn't needed until the next live edit.
	state.em:Destroy()
	state.em = nil
	state.topo = nil
	result.asset_id = id
end

local function mesh(cmd)
	local state = meshes[cmd.key]
	if state and (not state.part or not state.part:IsDescendantOf(workspace)) then
		-- Deleted in Studio: start over.
		if state.em then
			state.em:Destroy()
		end
		state = nil
		meshes[cmd.key] = nil
	end
	local result = { hash = cmd.hash, name = cmd.name }
	local isNew = state == nil

	if state and state.em and state.topo == cmd.topo then
		-- Same topology: move vertices, Studio redraws at once.
		local v = cmd.v
		for i, id in state.vids do
			local k = i * 3 - 2
			state.em:SetPosition(id, Vector3.new(v[k], v[k + 1], v[k + 2]))
		end
		local size = vec(cmd.size)
		if (size - state.size).Magnitude > 1e-3 then
			state.size = size
			state.dirty = true
		end
		result.rebuilt = false
	else
		local em, vids = buildMesh(cmd)
		if state and state.em then
			state.em:Destroy()
		end
		state = state or {}
		state.em, state.vids, state.topo, state.size = em, vids, cmd.topo, vec(cmd.size)
		result.rebuilt = true
	end

	local work = function()
		-- Where the part's pivot is in Studio now, if it was placed before.
		local kept = if cmd.keep_position and state.part and state.part.Parent then state.part:GetPivot() else nil
		if isNew then
			local part = findPart(cmd.key)
			local fresh = meshPartFrom(Content.fromObject(state.em), Enum.CollisionFidelity.Box)
			if part then
				if cmd.keep_position then
					kept = part:GetPivot()
				end
				part:ApplyMesh(fresh)
				part.Size = fresh.Size
				fresh:Destroy()
			else
				part = fresh
				part.Anchored = true
				part:AddTag(TAG)
				part:SetAttribute(ID_ATTR, cmd.key)
				part.Parent = folder()
			end
			part.Name = cmd.name
			state.part = part
			state.appliedAt = os.clock()
			meshes[cmd.key] = state
		elseif result.rebuilt then
			reapply(state)
		end
		place(state.part, cmd)
		if kept then
			-- Keep Studio Position: the mesh changes, the pivot stays put.
			state.part:PivotTo(kept)
			result.kept_position = true
		end
		setTexture(state, cmd, result)
		if cmd.commit then
			commit(state, cmd, result)
		end
	end
	if isNew or cmd.commit then
		recorded("Salt: import " .. cmd.name, work)
	else
		-- Live edits stay out of the undo history.
		work()
	end

	-- Collisions and size follow the shape, at most a few times a second
	-- while vertices move, and once more when they stop.
	if state.dirty and state.em then
		if os.clock() - (state.appliedAt or 0) > 0.4 then
			reapply(state)
		elseif not state.pending then
			state.pending = true
			task.delay(0.5, function()
				state.pending = false
				if state.dirty then
					reapply(state)
				end
			end)
		end
	end

	result.path = state.part:GetFullName()
	return result
end

local function removeMesh(cmd)
	local state = meshes[cmd.key]
	meshes[cmd.key] = nil
	if state and state.em then
		state.em:Destroy()
	end
	if state and state.image then
		state.image:Destroy()
	end
	local part = (state and state.part) or findPart(cmd.key)
	if part and part.Parent then
		recorded("Salt: remove " .. part.Name, function()
			part.Parent = nil
		end)
		return { removed = true }
	end
	return { removed = false }
end

--------------------------------------------------------------------------
-- Polling

local handlers = {
	run = runCode,
	query = query,
	apply = apply,
	playtest = playtest,
	end_test = endTest,
	relay_client = relayClient,
	mesh = mesh,
	mesh_remove = removeMesh,
}

local function handle(cmd)
	local h = handlers[cmd.type]
	if not h then
		return { id = cmd.id, ok = false, error = "this SaltLink plugin doesn't know " .. tostring(cmd.type) }
	end
	local ok, res = pcall(h, cmd)
	if ok then
		return { id = cmd.id, ok = true, value = res }
	end
	return { id = cmd.id, ok = false, error = tostring(res) }
end

local function throttle()
	local now = os.clock()
	while #recent > 0 and now - recent[1] > 60 do
		table.remove(recent, 1)
	end
	if #recent >= MAX_PER_MINUTE then
		task.wait(60 - (now - recent[1]))
	end
	table.insert(recent, os.clock())
end

local function post(body)
	throttle()
	local ok, res = pcall(HttpService.RequestAsync, HttpService, {
		Url = URL,
		Method = "POST",
		Headers = { ["Content-Type"] = "application/json", ["X-Salt-Token"] = TOKEN },
		Body = HttpService:JSONEncode(body),
	})
	if not ok then
		return nil, tostring(res)
	end
	if not res.Success then
		local msg = res.Body
		local okj, data = pcall(HttpService.JSONDecode, HttpService, res.Body)
		if okj and typeof(data) == "table" and data.error then
			msg = data.error
		end
		return nil, ("%d %s"):format(res.StatusCode, tostring(msg)), res.StatusCode
	end
	local okj, data = pcall(HttpService.JSONDecode, HttpService, res.Body)
	if not okj then
		return nil, "bad reply from Salt"
	end
	return data
end

local function placeName()
	if game.PlaceId ~= 0 then
		return ("%s (%d)"):format(game.Name, game.PlaceId)
	end
	return game.Name
end

local function loop()
	local results = {}
	local connected = false
	local backoff = 1
	local lastError = nil
	while running do
		local started = os.clock()
		local data, err, status = post({
			instance = INSTANCE,
			role = ROLE,
			place = placeName(),
			version = VERSION,
			results = results,
			wait = 15,
		})
		if data then
			results = {}
			backoff = 1
			lastError = nil
			if not connected then
				connected = true
				log(("connected to Salt (%s)"):format(ROLE))
			end
			for _, cmd in data.commands or {} do
				table.insert(results, handle(cmd))
			end
			-- Answer at once when there are results; keep the request rate
			-- down otherwise.
			local gap = MIN_GAP - (os.clock() - started)
			if gap > 0 then
				task.wait(gap)
			end
		else
			if connected then
				connected = false
				log("lost Salt: " .. tostring(err))
			elseif err ~= lastError then
				if status == 503 then
					log("Studio Link is off in Salt's settings")
				elseif status == 403 then
					log("Salt refused the pairing key; restart Studio to pick up the new one")
				elseif string.find(tostring(err), "not enabled") or string.find(tostring(err), "denied") then
					log("can't reach Salt: allow SaltLink's HTTP requests to 127.0.0.1 when Studio asks (" .. tostring(err) .. ")")
				else
					log("waiting for Salt (" .. tostring(err) .. ")")
				end
			end
			lastError = err
			-- Results for a Salt that went away are of no use to the next one.
			results = {}
			task.wait(backoff)
			backoff = math.min(backoff * 2, if status == 503 then 30 else 10)
		end
	end
end

plugin.Unloading:Connect(function()
	running = false
	for _, state in meshes do
		if state.em then
			state.em:Destroy()
		end
		if state.image then
			state.image:Destroy()
		end
	end
	task.spawn(post, { instance = INSTANCE, role = ROLE, bye = true })
end)

if ROLE == "client" then
	-- No HTTP here: answer the server's plugin instead (see relayClient).
	log("loaded (client), answering through the playtest server")
	task.spawn(function()
		local remote = game:GetService("ReplicatedStorage"):WaitForChild(RELAY, 120)
		if not remote then
			log("the playtest server's SaltLink didn't set up client commands")
			return
		end
		remote.OnClientInvoke = function(cmd)
			return handle(cmd)
		end
	end)
else
	log(("loaded (%s), connecting to Salt on 127.0.0.1:%d"):format(ROLE, PORT))
	if ROLE == "server" then
		relayRemote()
	end
	task.spawn(loop)
end
