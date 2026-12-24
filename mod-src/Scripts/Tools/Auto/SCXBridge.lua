-- SCXBridge.lua - SCX bridge (game side).
-- Loaded as an auto-tool at world start. Owns the TCP connection to
-- scx-host.exe (127.0.0.1:8767), answers host RPCs against the mod's real
-- component data, exposes the shared backend table used by SCXVM.lua and
-- the patched Display.lua.

if sm.scrapcomputers and sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx then
    return
end

dofile("$CONTENT_DATA/Scripts/Config.lua")

sm.scrapcomputers.backend = sm.scrapcomputers.backend or {}

-- The game's dofile discards chunk return values in this environment, so
-- the helper modules publish themselves via globals of the same env.
dofile("$CONTENT_DATA/Scripts/SCX/json.lua")
local JSON = SCX_JSON_MODULE

-- Native transport: scxbridge.dll IAT-hooks lua51!lua_setfenv and injects
-- global `scx` (connect/is_open/close/send_frame/recv_frame/now_ms) into
-- every script environment. Fallback to the old ffi transport if present.
local T = nil
local TERr = nil
local native_scx = nil
if type(scx) == "table" then
    native_scx = scx
end
if native_scx then
    T = { available = true, err = nil }
    T.init = function(host, port) return native_scx.connect() end
    T.is_open = function() return native_scx.is_open() == true end
    T.close = function() native_scx.close() end
    T.send_frame = function(ft, data) return native_scx.send_frame(ft, data) end
    T.wait_frame = function(ms) return native_scx.recv_frame(ms) end
    T.now_ms = function() return native_scx.now_ms() end
else
    T = nil
    TERr = "native scx global not injected"
end
TERr = TERr or (T and T.err) or (JSON == nil and "json module failed to load") or nil

local SCX = {}
sm.scrapcomputers.backend.scx = SCX

SCX.available = (T ~= nil and T.available == true)
SCX.load_err = TERr
SCX.port = 8767
SCX.nextId = 1
SCX.lastErr = nil
SCX.epoch = 0
SCX.computers = {}
SCX.vms = {}
SCX.displays = {}
SCX.displayInfo = {}
SCX.stats = { req = 0, rpc = 0, errs = 0, bins = 0, bytes = 0 }

-- Native audio helpers (Steam P2P multiplayer audio + distance attenuation).
-- Provided by scxbridge.dll's injected `scx` table; nil when unavailable.
local function native_audio_fn(name)
    if native_scx and type(native_scx[name]) == "function" then
        return function(...) return native_scx[name](...) end
    end
    return nil
end
SCX.steam_id = native_audio_fn("steam_id")
SCX.audio_host = native_audio_fn("audio_host")
SCX.audio_net_join = native_audio_fn("audio_net_join")
SCX.audio_net_leave = native_audio_fn("audio_net_leave")
SCX.audio_ping = native_audio_fn("audio_ping")
SCX.audio_gain = native_audio_fn("audio_gain")
SCX.audio_status = native_audio_fn("audio_status")

local function now_ms()
    if T and T.now_ms then return T.now_ms() end
    return math.floor(os.clock() * 1000)
end

-- ------------------------------------------------------------ wire helpers

-- Remote object handles. Some RPC results are tables of closures (the
-- Hologram object returned by Holograms.getObject, createBlueprint items,
-- ...) that cannot cross the JSON wire. Such a table is encoded as
-- { ["$h"] = hid }; the host turns it into a proxy whose method calls come
-- back as Computer RPC "__scxHCall" (hid, method, args...). Repeated
-- getObject(comp, id, index) results share one handle (cache_key) so a
-- per-tick getObject+setRotation loop does not allocate a handle per tick.
SCX.handles = {}
SCX.handleByKey = {}
SCX.handleNext = 0
local HANDLE_CAP = 4096

local function alloc_handle(obj, cache_key)
    if cache_key then
        local old = SCX.handleByKey[cache_key]
        if old and SCX.handles[old] then return old end
    end
    SCX.handleNext = SCX.handleNext + 1
    local hid = SCX.handleNext
    SCX.handles[hid] = obj
    if cache_key then SCX.handleByKey[cache_key] = hid end
    if hid > HANDLE_CAP and hid % 256 == 0 then
        local cut = hid - HANDLE_CAP
        for k = cut - 255, cut do
            if k > 0 then SCX.handles[k] = nil end
        end
    end
    return hid
end

local function to_wire(v, seen, hkey)
    local tv = type(v)
    if tv == "string" or tv == "number" or tv == "boolean" or tv == "nil" then
        return v
    elseif tv == "table" then
        if seen and seen[v] then return nil end
        local has_fn = false
        for _, val in pairs(v) do
            if type(val) == "function" then has_fn = true; break end
        end
        if has_fn then
            return { ["$h"] = alloc_handle(v, hkey) }
        end
        seen = seen or {}
        seen[v] = true
        local out = {}
        for k, val in pairs(v) do
            local wk = k
            if type(k) ~= "string" and type(k) ~= "number" then
                wk = tostring(k)
            end
            out[wk] = to_wire(val, seen)
        end
        seen[v] = nil
        return out
    elseif tv == "Color" then
        return { ["$c"] = { v.r, v.g, v.b, v.a } }
    elseif tv == "Vec3" or tv == "vec3" then
        return { ["$v"] = { v.x, v.y, v.z } }
    elseif tv == "Quat" or tv == "quat" then
        return { ["$q"] = { v.x, v.y, v.z, v.w } }
    elseif tv == "Uuid" or tv == "uuid" then
        local ok, s = pcall(tostring, v)
        local m = (ok and type(s) == "string") and s:match(
            "(%x%x%x%x%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%x%x%x%x%x%x%x%x)") or nil
        return { ["$u"] = m or "00000000-0000-0000-0000-000000000000" }
    end
    return tostring(v)
end

local function from_wire(v)
    if type(v) ~= "table" then return v end
    local c = v["$c"]
    if type(c) == "table" then
        local ok, col
        if c[4] ~= nil then
            ok, col = pcall(sm.color.new, c[1], c[2], c[3], c[4])
            if not ok then ok, col = pcall(sm.color.new, c[1], c[2], c[3]) end
        else
            ok, col = pcall(sm.color.new, c[1], c[2], c[3])
        end
        if ok then return col end
    end
    local p = v["$v"]
    if type(p) == "table" then
        local ok, vec = pcall(sm.vec3.new, p[1], p[2], p[3])
        if ok then return vec end
    end
    local q = v["$q"]
    if type(q) == "table" then
        local ok, quat = pcall(sm.quat.new, q[1], q[2], q[3], q[4])
        if ok then return quat end
    end
    local u = v["$u"]
    if type(u) == "string" then
        local ok, uu = pcall(sm.uuid.new, u)
        if ok then return uu end
    end
    local out = {}
    for k, val in pairs(v) do
        out[k] = from_wire(val)
    end
    return out
end

SCX.to_wire = to_wire
SCX.from_wire = from_wire

-- ------------------------------------------------------------ connection

local function ensure_conn()
    if not SCX.available then
        return nil, "SCX transport unavailable: " .. tostring(SCX.load_err)
    end
    -- All players have the package installed, but only the world host runs
    -- computer Lua and computes. Remote clients just apply display ops that
    -- arrive from the host over the normal Scrap Mechanic network.
    if sm.isHost == false then
        return nil, "client (not the world host)"
    end
    if T.is_open() then return true end
    local ok, err = T.init("127.0.0.1", SCX.port)
    if not ok then
        SCX.lastErr = err
        return nil, err
    end
    T.send_frame(1, JSON.encode({ t = "hello", v = 1, role = "server" }))
    -- New host process = fresh, empty Lua states. Bump the epoch so every
    -- SCXVM re-registers itself (comp_open + reset/require/onLoad) on its
    -- next tick; stale async callbacks from the previous connection are
    -- dropped (the VM whose call was in flight is reset in _reopen).
    SCX.epoch = SCX.epoch + 1
    SCX.asyncPending = {}
    if sm.scrapcomputers and sm.scrapcomputers.logger then
        sm.scrapcomputers.logger.info("SCXBridge", "connected to host (epoch " ..
            tostring(SCX.epoch) .. ")")
    end
    return true
end

-- Public helper for SCXVM: make sure the TCP connection to the host is up
-- (connecting/reconnecting bumps SCX.epoch on a fresh host process).
SCX.ensure_connected = ensure_conn

-- ------------------------------------------------------------ component RPC

local function data_function(comp, id, method)
    local list = sm.scrapcomputers.dataList[comp]
    local data = list and list[id]
    if not data then
        error("component not found: " .. tostring(comp) .. " #" .. tostring(id))
    end
    local fn = data[method]
    if type(fn) ~= "function" then
        error("unknown component method: " .. tostring(comp) .. "." .. tostring(method))
    end
    return fn
end

local function handle_computer_rpc(cid, method, args)
    local comp = SCX.computers[cid]
    if method == "getFont" then
        local font, err = sm.scrapcomputers.fontManager.getFont(args[1])
        if not font then error(err or "font not found") end
        return { font }
    elseif method == "getFontNames" then
        return { sm.scrapcomputers.fontManager.getFontNames() }
    elseif method == "getServerTick" then
        return { sm.game.getServerTick() }
    elseif method == "getTimeOfDay" then
        return { sm.game.getTimeOfDay() }
    elseif method == "getPowerInfo" then
        if comp and comp.sv then
            return { comp.sv.totalPPTNeeded or 0, comp.sv.receivingPower or 0 }
        end
        return { 0, 0 }
    elseif method == "timeFormatEpoch" then
        return { sm.scrapcomputers.time.formatEpoch(unpack(args)) }
    elseif method == "getConfig" then
        return { sm.scrapcomputers.config.getConfig(args[1]) }
    elseif method == "getConfigByIndex" then
        return { sm.scrapcomputers.config.getConfigByIndex(args[1]) }
    elseif method == "getTotalConfigurations" then
        return { sm.scrapcomputers.config.getTotalConfigurations() }
    elseif method == "configExists" then
        return { sm.scrapcomputers.config.configExists(args[1]) }
    elseif method == "nameToId" then
        return { sm.scrapcomputers.config.nameToId(args[1]) }
    elseif method == "getConfigNames" then
        local list = {}
        for _, cfg in pairs(sm.scrapcomputers.config.configurations) do
            table.insert(list, cfg.id)
        end
        return { list }
    elseif method == "jsonOpen" then
        local ok, res = pcall(sm.json.open, args[1], false)
        if not ok then return {} end
        return { res }
    elseif method == "jsonFileExists" then
        return { sm.json.fileExists(args[1]) == true }
    elseif method == "jsonParse" then
        return { sm.json.parseJsonString(args[1]) }
    elseif method == "exampleGetExamples" then
        return { sm.scrapcomputers.exampleManager.getExamples() }
    elseif method == "exampleGetTotalExamples" then
        return { sm.scrapcomputers.exampleManager.getTotalExamples() }
    elseif method == "languageGetSelectedLanguage" then
        local lm = sm.scrapcomputers.languageManager
        local ok, lang = pcall(lm.getSelectedLanguage)
        if ok and type(lang) == "string" then return { lang } end
        -- getSelectedLanguage may trigger autoDetectLanguage(), which calls
        -- the client-only sm.gui.getCurrentLanguage() -> "Sandbox violation"
        -- when this RPC runs from the server callback (multiplayer host/client
        -- context). Fall back to the current/configured language and cache it
        -- so the detection is not retried on every call.
        local fallback = lm.currentLanguage
        local cfg = nil
        local okc, c = pcall(sm.scrapcomputers.config.getConfig, "scrapcomputers.global.selectedLanguage")
        if okc and type(c) == "table" and type(c.options) == "table" then
            cfg = c
            if type(fallback) ~= "string" then fallback = c.options[c.selectedOption] end
        end
        if type(fallback) ~= "string" then fallback = "English" end
        if cfg then
            lm.currentLanguage = fallback
            lm.lastConfigOption = cfg.selectedOption
        end
        return { fallback }
    elseif method == "languageGetLanguages" then
        return { sm.scrapcomputers.languageManager.getLanguages() }
    elseif method == "languageGetTotalLanguages" then
        return { sm.scrapcomputers.languageManager.getTotalLanguages() }
    elseif method == "__scxHCall" then
        -- Remote object handle call: args = { hid, method, ... }
        local hid = args[1]
        local mname = args[2]
        local obj = SCX.handles[hid]
        if not obj then error("object handle expired") end
        local fn = obj[mname]
        if type(fn) ~= "function" then
            error("unknown object method: " .. tostring(mname))
        end
        return { fn(unpack(args, 3)) }
    end
    error("unknown computer RPC method: " .. tostring(method))
end

-- Camera frame/video rendering for SCX displays: the original mod draws
-- op 100 on clients; we instead run the server-side (virtual-display) code
-- path with a fake negative display id and collect the pixels the camera
-- draws, returning them packed as one number per pixel:
--   v = (y * 2048 + x) * 2^24 + color
local SCX_CAMERA_RENDER = {
    video = true, advancedVideo = true, frame = true,
    advancedFrame = true, depthFrame = true, maskedFrame = true,
}

local function handle_camera_render(cameraId, method, args)
    local list = sm.scrapcomputers.dataList["Cameras"]
    local camData = list and list[cameraId]
    if not camData then error("component not found: Cameras #" .. tostring(cameraId)) end
    local fn = camData[method]
    if type(fn) ~= "function" then error("unknown camera method: " .. tostring(method)) end
    local realId = tonumber(args[1]) or 0
    local resetCache = args[2] == true
    local backend = sm.scrapcomputers.backend
    local fakeId = -1000000000 - (realId % 100000000)
    local pixels = {}
    local n = 0
    -- Reset the camera colour cache only when the host display was cleared
    -- (or on first use): otherwise pixels that did not change are skipped,
    -- which keeps the per-tick cost tiny on a static scene.
    if resetCache and backend.cameraColorCache then backend.cameraColorCache[fakeId] = nil end
    local oldDraw = backend.displayCameraDraw[fakeId]
    backend.displayCameraDraw[fakeId] = function(x, y, color)
        n = n + 1
        pixels[n] = (y * 2048 + x) * 16777216 + (color % 16777216)
    end
    local realDisp = sm.scrapcomputers.dataList["Displays"] and sm.scrapcomputers.dataList["Displays"][realId]
    local w, h = 0, 0
    local threshold = 0.05
    if realDisp then
        pcall(function() w, h = realDisp.getDimensions() end)
        pcall(function() threshold = realDisp.getOptimizationThreshold() end)
    end
    local fakeDisplay = {
        getId = function() return fakeId end,
        getDimensions = function() return w, h end,
        getOptimizationThreshold = function() return threshold end,
    }
    local rest = {}
    for i = 3, #args do rest[#rest + 1] = args[i] end
    local ok, err = pcall(function()
        fn(fakeDisplay, unpack(rest))
    end)
    backend.displayCameraDraw[fakeId] = oldDraw
    if not ok then error(err) end
    return pixels
end

local function handle_registers_rpc(cid, method, args)
    local comp = SCX.computers[cid]
    if not comp then error("unknown computer #" .. tostring(cid)) end
    if method == "get" then
        local readers = sm.scrapcomputers.componentManager.getComponentsSimplified("InputRegisters", comp.interactable, true)
        for _, reader in pairs(readers) do
            if reader.name == args[1] then
                return { reader.power }
            end
        end
        error("Input Register not found!")
    elseif method == "set" then
        local power = args[2]
        if type(power) == "boolean" then power = power and 1 or 0 end
        local writers = sm.scrapcomputers.componentManager.getComponentsSimplified("OutputRegisters", comp.interactable, true)
        for _, writer in pairs(writers) do
            if writer.name == args[1] then
                sm.event.sendToInteractable(writer.SC_PRIVATE_interactable, "sv_onReceivePowerUpdate", power, sm.event.types.instant)
                return {}
            end
        end
        error("Output Register not found!")
    end
    error("unknown registers RPC method: " .. tostring(method))
end

-- Execute one queued void command (fire-and-forget from the host). Never
-- raises: errors are logged and counted.
function SCX.exec_cmd(comp, id, method, args, cid)
    args = args or {}
    local ok, err = pcall(function()
        if comp == "Registers" and method == "set" then
            local comp_obj = SCX.computers[cid]
            if not comp_obj then error("unknown computer #" .. tostring(cid)) end
            local power = args[2]
            if type(power) == "boolean" then power = power and 1 or 0 end
            local writers = sm.scrapcomputers.componentManager.getComponentsSimplified(
                "OutputRegisters", comp_obj.interactable, true)
            for _, writer in pairs(writers) do
                if writer.name == args[1] then
                    sm.event.sendToInteractable(writer.SC_PRIVATE_interactable,
                        "sv_onReceivePowerUpdate", power, sm.event.types.instant)
                    return
                end
            end
            error("Output Register not found!")
        else
            local fn = data_function(comp, id, method)
            fn(unpack(args))
        end
    end)
    if not ok then
        SCX.stats.errs = SCX.stats.errs + 1
        pcall(function()
            sm.scrapcomputers.logger.warn("SCXBridge",
                "cmd " .. tostring(comp) .. "." .. tostring(method) .. ": " .. tostring(err))
        end)
    end
end

function SCX.apply_cmds(cmds, cid)
    if type(cmds) ~= "table" then return end
    for i = 1, #cmds do
        local cm = cmds[i]
        if type(cm) == "table" then
            local args = {}
            if type(cm.a) == "table" then
                for j = 1, #cm.a do
                    args[j] = from_wire(cm.a[j])
                end
            end
            SCX.exec_cmd(cm.c, cm.i, cm.m, args, cid)
        end
    end
end

function SCX.process_rpc(msg)
    SCX.stats.rpc = SCX.stats.rpc + 1
    -- Commands queued before this sync RPC must be applied first so that
    -- e.g. setReg followed by getReg in one tick sees the new value.
    if type(msg.cmds) == "table" and #msg.cmds > 0 then
        pcall(SCX.apply_cmds, msg.cmds, msg.cid)
    end
    local rid = msg.rid
    local ok, err = pcall(function()
        local comp = msg.comp
        local cid = msg.cid
        local id = msg.id
        local method = msg.m
        local args = {}
        if type(msg.a) == "table" then
            for i = 1, #msg.a do
                args[i] = from_wire(msg.a[i])
            end
        end
        local results
        if comp == "Computer" then
            results = handle_computer_rpc(cid, method, args)
        elseif comp == "Registers" then
            results = handle_registers_rpc(cid, method, args)
        elseif comp == "Cameras" and SCX_CAMERA_RENDER[method] then
            results = { handle_camera_render(id, method, args) }
        else
            local fn = data_function(comp, id, method)
            results = { fn(unpack(args)) }
        end
        local hkey = nil
        if method == "getObject" then
            hkey = tostring(comp) .. ":" .. tostring(id) .. ":" .. tostring(method) .. ":" .. tostring(args[1])
        end
        local enc = {}
        if type(results) == "table" then
            for i = 1, #results do
                enc[i] = to_wire(results[i], nil, hkey)
            end
        end
        T.send_frame(1, JSON.encode({ t = "rpc_res", rid = rid, ok = true, r = enc }))
    end)
    if not ok then
        SCX.stats.errs = SCX.stats.errs + 1
        local e = tostring(err)
        T.send_frame(1, JSON.encode({ t = "rpc_res", rid = rid, ok = false, e = e }))
    end
end

-- ------------------------------------------------------------ request pump

SCX.asyncPending = {}

local function read_bins(m, timeout_ms)
    local bins = {}
    local binCount = tonumber(m.bins) or 0
    for _ = 1, binCount do
        local bft, bdata = T.wait_frame(math.max(5, timeout_ms or 50))
        if bft == 2 then
            bins[#bins + 1] = bdata
            SCX.stats.bins = SCX.stats.bins + 1
        else
            return nil, "missing BIN frame"
        end
    end
    if m.bin_len then
        local bft, bdata = T.wait_frame(math.max(5, timeout_ms or 50))
        if bft == 2 then
            m._bin = bdata
            SCX.stats.bins = SCX.stats.bins + 1
        else
            return nil, "missing scene BIN frame"
        end
    end
    m._bins = bins
    return true
end

local function finish_async(m)
    local cb = SCX.asyncPending[m.id]
    if not cb then return end
    SCX.asyncPending[m.id] = nil
    local ok, err = read_bins(m, 50)
    if not ok then
        T.close()
        cb({ t = "res", id = m.id, ok = false, e = err })
    else
        cb(m)
    end
end

-- Non-blocking drain of everything the host already sent. Handles rpc
-- requests and async responses.
function SCX.pump()
    local ok = ensure_conn()
    if not ok then return end
    while true do
        local ft, data = T.wait_frame(0)
        if ft == nil then
            if data ~= "timeout" then
                T.close()
                if sm.scrapcomputers and sm.scrapcomputers.logger then
                    pcall(sm.scrapcomputers.logger.info, "SCXBridge",
                        "connection closed: " .. tostring(data))
                end
            end
            return
        end
        if ft == 1 then
            local okj, m = pcall(JSON.decode, data)
            if okj and type(m) == "table" then
                if m.t == "rpc" then
                    SCX.process_rpc(m)
                elseif m.t == "res" then
                    if SCX.asyncPending[m.id] then
                        finish_async(m)
                    end
                end
            end
        end
    end
end

-- Called from the auto-tool's global server_onFixedUpdate every tick: keeps
-- the host connection alive and re-registers computers after a host restart
-- even if their own onUpdate callbacks are not running at that moment.
function SCX._server_tick()
    if not SCX.available then return end
    local ok = ensure_conn()
    if not ok then return end
    SCX.pump()
    local ep = SCX.epoch or 0
    if ep == 0 then return end
    for cid, vm in pairs(SCX.vms) do
        if vm and (vm.epoch or 0) ~= ep
            and not vm._inReopen and not vm._syncing then
            local okr, err = pcall(vm._sync_host, vm)
            if not okr then
                pcall(function()
                    sm.scrapcomputers.logger.warn("SCXBridge",
                        "sync_host cid=" .. tostring(cid) .. " error: " .. tostring(err))
                end)
            end
        end
    end
end

-- Send a request without waiting; cb(res) fires from SCX.pump() (or from
-- the wait loop of SCX.request()) when the response arrives.
function SCX.send_async(method, params, cb)
    local ok, err = ensure_conn()
    if not ok then return nil, err end
    local id = SCX.nextId
    SCX.nextId = (id % 1000000000) + 1
    local payload = JSON.encode({ t = "req", id = id, m = method, p = params or {} })
    local sok, serr = T.send_frame(1, payload)
    if not sok then
        T.close()
        return nil, serr
    end
    SCX.stats.req = SCX.stats.req + 1
    if cb then SCX.asyncPending[id] = cb end
    return id
end

function SCX.request(method, params, timeout_ms)
    local id, serr = SCX.send_async(method, params, nil)
    if not id then return nil, serr end
    local deadline = now_ms() + (timeout_ms or 60)
    while true do
        local rem = deadline - now_ms()
        if rem <= 0 then
            SCX.lastErr = "timeout"
            SCX.stats.errs = SCX.stats.errs + 1
            return nil, "timeout"
        end
        local ft, data = T.wait_frame(rem)
        if ft == nil then
            if data == "timeout" then
                SCX.lastErr = "timeout"
                SCX.stats.errs = SCX.stats.errs + 1
                return nil, "timeout"
            end
            T.close()
            SCX.lastErr = data
            SCX.stats.errs = SCX.stats.errs + 1
            return nil, data or "transport error"
        end
        if ft == 1 then
            local okj, m = pcall(JSON.decode, data)
            if okj and type(m) == "table" then
                if m.t == "rpc" then
                    SCX.process_rpc(m)
                elseif m.t == "res" then
                    if m.id == id then
                        local rok, rerr = read_bins(m, math.max(10, deadline - now_ms()))
                        if not rok then
                            T.close()
                            return nil, rerr
                        end
                        return m
                    elseif SCX.asyncPending[m.id] then
                        finish_async(m)
                    end
                end
            end
        end
    end
end

-- ------------------------------------------------------------ registries

function SCX.register_computer(cid, instance, vm)
    SCX.computers[cid] = instance
    if vm then SCX.vms[cid] = vm end
end

function SCX.unregister_computer(cid)
    SCX.computers[cid] = nil
    SCX.vms[cid] = nil
end

function SCX.register_display(id, instance, info)
    SCX.displays[id] = instance
    if info then SCX.displayInfo[id] = info end
end

function SCX.unregister_display(id)
    SCX.displays[id] = nil
    SCX.displayInfo[id] = nil
end

local function read_u32_le(s, pos)
    local b1, b2, b3, b4 = string.byte(s, pos, pos + 3)
    if not b4 then return nil end
    return b1 + b2 * 256 + b3 * 65536 + b4 * 16777216
end

-- Per-tick polling cache shared by all computers: each keyboard/display/
-- register is read from the game dataList at most once per server tick.
local function poll_bucket(name)
    local ok, tick = pcall(sm.game.getServerTick)
    if not ok or type(tick) ~= "number" then
        -- no reliable tick: do not cache, every call reads fresh data
        local fresh = { kbd = {}, disp = {}, dispTbl = {}, reg = {} }
        return fresh[name]
    end
    local c = SCX._pollCache
    if not c or c.tick ~= tick then
        c = { tick = tick, kbd = {}, disp = {}, dispTbl = {}, reg = {} }
        SCX._pollCache = c
    end
    return c[name]
end

function SCX.poll_keyboard(id)
    local b = poll_bucket("kbd")
    local e = b[id]
    if e ~= nil then return e or nil end
    local dl = sm.scrapcomputers.dataList["Keyboards"]
    local d = dl and dl[id]
    local res = false
    if d then
        local okp, pressed = pcall(d.isPressed)
        local okk, key = pcall(d.getLatestKeystroke)
        res = { pressed = okp and pressed == true or false, key = (okk and key) or "" }
    end
    b[id] = res
    return res or nil
end

function SCX.poll_touch(id)
    local b = poll_bucket("disp")
    local e = b[id]
    if e ~= nil then return e or nil end
    local dl = sm.scrapcomputers.dataList["Displays"]
    local d = dl and dl[id]
    local res = false
    if d then
        local okt, t = pcall(d.getTouchData)
        if okt and type(t) == "table" then
            res = { x = t.x, y = t.y, state = t.state,
                    pressType = t.pressType, name = t.name }
        end
    end
    b[id] = res
    return res or nil
end

function SCX.poll_touch_table(id)
    local b = poll_bucket("dispTbl")
    local e = b[id]
    if e ~= nil then return e or {} end
    local dl = sm.scrapcomputers.dataList["Displays"]
    local d = dl and dl[id]
    local res = false
    if d then
        local okt, t = pcall(d.getTouchTable)
        if okt and type(t) == "table" then res = t end
    end
    b[id] = res
    return res or {}
end

function SCX.poll_register(id)
    local b = poll_bucket("reg")
    local e = b[id]
    if e ~= nil then return e or nil end
    local dl = sm.scrapcomputers.dataList["InputRegisters"]
    local d = dl and dl[id]
    local res = false
    if d then res = { name = d.name, power = d.power } end
    b[id] = res
    return res or nil
end

SCX.outbox = {}

function SCX.dispatch_bins(bins)
    if type(bins) ~= "table" then return end
    for i = 1, #bins do
        local block = bins[i]
        local did = read_u32_le(block, 1)
        if did then
            -- Do not call the Display script from the Computer script
            -- context (network sandbox rejects cross-script sends). Queue
            -- the block; Display.server_onFixedUpdate sends it itself.
            local q = SCX.outbox[did]
            if not q then q = {}; SCX.outbox[did] = q end
            q[#q + 1] = block
            if #q > 64 then table.remove(q, 1) end
        end
    end
end

function SCX.scene_get(did)
    local res, err = SCX.request("scene_get", { did = did }, 500)
    if not res or not res.ok then return nil, err or (res and res.e) or "scene_get failed" end
    if type(res._bins) == "table" and #res._bins > 0 then
        return res._bins
    end
    if res._bin then
        return { res._bin }
    end
    return nil, "empty scene"
end

-- ------------------------------------------------------------ snapshots

function SCX.collect_files(fs)
    local out = {}
    if not fs then return out end
    local oldPath = "/"
    pcall(function() oldPath = fs:getCurrentPath() end)
    local function walk(path)
        local ok, list = pcall(function() return fs:list(path) end)
        if not ok or type(list) ~= "table" then return end
        for _, entry in ipairs(list) do
            local name, kind = entry[1], entry[2]
            local child = (path == "/" and "" or path) .. "/" .. name
            if kind == "directory" then
                walk(child)
            else
                local rok, content = pcall(function() return fs:readFile(child) end)
                if rok and type(content) == "string" then
                    out[child] = content
                end
            end
        end
    end
    pcall(function() fs:setCurrentPath("/") end)
    walk("/")
    pcall(function() fs:setCurrentPath(oldPath) end)
    return out
end

local SNAPSHOT_TYPES = {
    "Displays", "Terminals", "Keyboards", "Harddrives", "Speakers",
    "InputRegisters", "OutputRegisters", "Holograms", "Networks",
    "NetworkPorts", "Cameras", "Motors", "Lasers", "GPSs",
    "SeatControllers", "Lights", "GravityControllers",
    "RadarWarningReceivers", "CollisionDetectors", "PowerComponents",
    "Radars", "Antennas",
}

function SCX.build_components(classInstance)
    local out = {}
    if not classInstance or not classInstance.interactable then return out end
    for _, compType in ipairs(SNAPSHOT_TYPES) do
        local list = {}
        local private = (compType == "InputRegisters" or compType == "OutputRegisters")
        local ok, comps = pcall(sm.scrapcomputers.componentManager.getComponentsSimplified,
            compType, classInstance.interactable, private)
        if ok and type(comps) == "table" then
            for _, c in pairs(comps) do
                local idok, id = pcall(function() return c.getId() end)
                if idok and id then
                    local props = {}
                    if compType == "Displays" then
                        local info = SCX.displayInfo[id]
                        if info then
                            props = {
                                width = info.width,
                                height = info.height,
                                scale = info.scale,
                                isAircraftDisplay = info.isAircraftDisplay == true,
                                panelOffset = info.panelOffset,
                            }
                        end
                    elseif compType == "InputRegisters" or compType == "OutputRegisters" then
                        props = { name = c.name, power = c.power }
                    end
                    list[#list + 1] = { id = id, props = props }
                end
            end
        end
        out[compType] = list
    end
    return out
end

-- class registration for the auto-tool loader
SCXBridgeClass = class()
function SCXBridgeClass:server_onCreate() end
function SCXBridgeClass:server_onFixedUpdate()
    -- Global per-tick driver: reconnect / re-sync computers after a host
    -- restart, independent of the computers' own update conditions.
    local scx = sm.scrapcomputers and sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx
    if scx and scx._server_tick then
        pcall(scx._server_tick)
    end
end

if sm.scrapcomputers.logger then
    sm.scrapcomputers.logger.info("SCXBridge", "loaded; transport=" ..
        tostring(SCX.available) .. " native=" .. tostring(native_scx ~= nil) ..
        " json=" .. tostring(JSON ~= nil) .. " err=" .. tostring(SCX.load_err))
end
