-- SCXVM.lua - game-side drop-in proxy for Computer.LuaVM.
-- Same method surface is used by Computer.lua; all user Lua execution and
-- display rasterization happens in the external scx-host process.

SCXVM = {}

local function get_scx()
    if sm.scrapcomputers and sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx then
        return sm.scrapcomputers.backend.scx
    end
    pcall(dofile, "$CONTENT_DATA/Scripts/Tools/Auto/SCXBridge.lua")
    return sm.scrapcomputers and sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx
end

local CB_NAMES = {
    "onLoad", "onUpdate", "onError", "onReload", "onPowerLoss", "onDestroy",
}

local function make_env_proxy(vm)
    local env = {}
    for _, key in ipairs(CB_NAMES) do
        if key == "onUpdate" then
            env[key] = function(...)
                return vm:_on_update(...)
            end
        else
            env[key] = function(...)
                vm._stateFullNeeded = true
                vm:_sync_host()
                if vm.exception.hasException then
                    error(vm.exception.errMsg or "SCX reconnect error", 0)
                end
                local n = select("#", ...)
                local args = {}
                for i = 1, n do args[i] = select(i, ...) end
                -- Heavy onLoad scripts (e.g. filling a 512x512 display pixel
                -- by pixel) can take a few hundred ms in the host; allow for
                -- that instead of failing with a spurious timeout.
                local res, err = vm:_request("call", {
                    cid = vm.cid, fn = key, args = args,
                }, 5000)
                if not res then
                    error("SCX bridge error: " .. tostring(err), 0)
                end
                if not res.ok then
                    error(res.e or "SCX script error", 0)
                end
                return nil
            end
        end
    end
    return env
end

function SCXVM:init(mainCodeFS, byteCodeFS, requestBCSyncFunc, classInstance, debugEnabled, encrypted)
    local vm = {}
    for k, v in pairs(SCXVM) do vm[k] = v end
    vm.mainCodeFS = mainCodeFS
    vm.byteCodeFS = byteCodeFS
    vm.requestBCSyncFunc = requestBCSyncFunc
    vm.classInstance = classInstance
    vm.cid = classInstance.shape.id
    vm.debugInfoEnabled = debugEnabled
    vm.encrypted = encrypted
    vm.password = ""
    vm.exception = { hasException = false, errMsg = "" }
    vm.luaState = { memory = { old = 0, new = 0 } }
    vm.pendingLogs = {}
    vm.enviroment = make_env_proxy(vm)
    vm.lastTransportErr = nil
    vm.pendingCall = false
    vm.epoch = 0
    vm.started = false
    vm.transportFails = 0
    vm._syncing = false
    vm._inReopen = false
    vm._statePrev = nil
    vm._stateFullNeeded = true
    vm:_refresh_component_lists()

    local scx = get_scx()
    if scx then
        scx.register_computer(vm.cid, classInstance, vm)
        local res, err = vm:_request("comp_open", {
            cid = vm.cid,
            components = scx.build_components(classInstance),
            files = scx.collect_files(mainCodeFS),
        }, 150)
        if scx.epoch then vm.epoch = scx.epoch end
        if not res then
            vm.lastTransportErr = err
        elseif not res.ok then
            vm:forceSetException(res.e or "comp_open failed")
        end
    else
        vm.lastTransportErr = "SCX bridge script not loaded"
    end
    return vm
end

function SCXVM:_absorb(res)
    if type(res) ~= "table" then return end
    if type(res.cmds) == "table" and #res.cmds > 0 then
        local scx = get_scx()
        if scx and scx.apply_cmds then
            pcall(scx.apply_cmds, res.cmds, self.cid)
        end
    end
    if type(res.mem) == "table" and #res.mem >= 2 then
        self.luaState.memory.old = tonumber(res.mem[1]) or 0
        self.luaState.memory.new = tonumber(res.mem[2]) or 0
    end
    if type(res.logs) == "table" then
        for i = 1, #res.logs do
            self.pendingLogs[#self.pendingLogs + 1] = res.logs[i]
        end
    end
    local inst = self.classInstance
    if type(res.chats) == "table" and #res.chats > 0 and inst and inst.network then
        for i = 1, #res.chats do
            pcall(function()
                inst.network:sendToClients("cl_chatMessage",
                    "[#3A96DDS#3b78ffC#eeeeee]: " .. tostring(res.chats[i]))
            end)
        end
    end
    if type(res.alerts) == "table" and #res.alerts > 0 and inst and inst.network then
        for i = 1, #res.alerts do
            local a = res.alerts[i]
            pcall(function()
                inst.network:sendToClients("cl_alertMessage", { a[1], a[2] })
            end)
        end
    end
    if type(res._bins) == "table" and #res._bins > 0 then
        local scx = get_scx()
        if scx then scx.dispatch_bins(res._bins) end
    end
end

function SCXVM:_request(method, params, timeout_ms)
    local scx = get_scx()
    if not scx then
        return nil, self.lastTransportErr or "SCX bridge unavailable"
    end
    local res, err = scx.request(method, params, timeout_ms or 100)
    if not res then
        self.lastTransportErr = err
        return nil, err
    end
    self:_absorb(res)
    return res
end

function SCXVM:_refresh_component_lists()
    self.kbdIds = {}
    self.dispIds = {}
    self.regIds = {}
    local inst = self.classInstance
    if not (inst and inst.interactable and sm.scrapcomputers and sm.scrapcomputers.componentManager) then
        return
    end
    local cm = sm.scrapcomputers.componentManager
    local function collect(typeName, out)
        local ok, list = pcall(cm.getComponentsSimplified, typeName, inst.interactable, true)
        if not ok or type(list) ~= "table" then return end
        for _, c in pairs(list) do
            local iok, id = pcall(function() return c.getId() end)
            if iok and id then out[#out + 1] = id end
        end
    end
    collect("Keyboards", self.kbdIds)
    collect("Displays", self.dispIds)
    do
        local okr, list = pcall(cm.getComponentsSimplified, "InputRegisters", inst.interactable, true)
        if okr and type(list) == "table" then
            for _, c in pairs(list) do
                local iok, id = pcall(function() return c.getId() end)
                if iok and id then self.regIds[#self.regIds + 1] = id end
            end
        end
    end
end

-- Per-tick input snapshot sent with the async onUpdate request: avoids
-- synchronous RPC round-trips from inside the host Lua tick. After a full
-- snapshot only changed keyboard/display/register entries are sent (delta);
-- the host merges them into SCX_STATE in place.
local function copy_touch_table(t)
    if type(t) ~= "table" then return {} end
    local out = {}
    for k, v in pairs(t) do
        if type(v) == "table" then
            out[k] = { x = v.x, y = v.y, state = v.state,
                       pressType = v.pressType, name = v.name }
        else
            out[k] = v
        end
    end
    return out
end

local function state_tbl_eq(a, b)
    if a == b then return true end
    if type(a) ~= "table" or type(b) ~= "table" then return false end
    for k, v in pairs(a) do
        local bv = b[k]
        if type(v) == "table" then
            if not state_tbl_eq(v, bv) then return false end
        elseif bv ~= v then
            return false
        end
    end
    for k in pairs(b) do
        if a[k] == nil then return false end
    end
    return true
end

function SCXVM:_build_state()
    local scx = get_scx()
    local full = self._stateFullNeeded == true or self._statePrev == nil
    if not self._statePrev then
        self._statePrev = { keyboards = {}, displays = {}, registers = {} }
    end
    local prev = self._statePrev
    local state = { full = full }
    if full then self._stateFullNeeded = false end
    local okT, tick = pcall(sm.game.getServerTick)
    if okT then state.tick = tick end
    local okD, tod = pcall(sm.game.getTimeOfDay)
    if okD then state.time = tod end
    local inst = self.classInstance
    if inst and inst.sv then
        state.power = { inst.sv.totalPPTNeeded or 0, inst.sv.receivingPower or 0 }
    end

    local usePoll = scx and scx.poll_keyboard
    local dl = nil
    if not usePoll then dl = sm.scrapcomputers and sm.scrapcomputers.dataList end

    local kbd, disp, reg = {}, {}, {}

    -- keyboards
    local seenK = {}
    for _, id in ipairs(self.kbdIds or {}) do
        local t = nil
        if usePoll then
            local pt = scx.poll_keyboard(id)
            if pt then t = { pressed = pt.pressed, key = pt.key } end
        elseif dl then
            local d = dl["Keyboards"] and dl["Keyboards"][id]
            if d then
                local okp, pressed = pcall(d.isPressed)
                local okk, key = pcall(d.getLatestKeystroke)
                t = { pressed = okp and pressed == true or false, key = (okk and key) or "" }
            end
        end
        if t then
            seenK[id] = true
            local p = prev.keyboards[id]
            if full or not p or p.pressed ~= t.pressed or p.key ~= t.key then
                kbd[id] = t
                prev.keyboards[id] = { pressed = t.pressed, key = t.key }
            end
        end
    end
    for id in pairs(prev.keyboards) do
        if not seenK[id] then
            prev.keyboards[id] = nil
            if not full then kbd[id] = false end
        end
    end

    -- displays
    local seenD = {}
    for _, id in ipairs(self.dispIds or {}) do
        local has, data, tbl = false, nil, {}
        if usePoll then
            local t = scx.poll_touch(id)
            has = t ~= nil
            if t then
                data = { x = t.x, y = t.y, state = t.state,
                         pressType = t.pressType, name = t.name }
            end
            tbl = copy_touch_table(scx.poll_touch_table(id))
        elseif dl then
            local d = dl["Displays"] and dl["Displays"][id]
            if d then
                local okt, t = pcall(d.getTouchData)
                local tblOk, tt = pcall(d.getTouchTable)
                has = okt and type(t) == "table"
                if has then
                    data = { x = t.x, y = t.y, state = t.state,
                             pressType = t.pressType, name = t.name }
                end
                tbl = copy_touch_table(tblOk and tt or {})
            end
        end
        local entry = { has = has, tbl = tbl }
        if data then entry.data = data end
        seenD[id] = true
        local p = prev.displays[id]
        local changed = full or not p or p.has ~= entry.has
            or not state_tbl_eq(p.tbl, entry.tbl)
            or not state_tbl_eq(p.data, entry.data)
        if changed then
            disp[id] = entry
            prev.displays[id] = {
                has = entry.has,
                tbl = copy_touch_table(entry.tbl),
                data = data and { x = data.x, y = data.y, state = data.state,
                                  pressType = data.pressType, name = data.name } or nil,
            }
        end
    end
    for id in pairs(prev.displays) do
        if not seenD[id] then
            prev.displays[id] = nil
            if not full then disp[id] = false end
        end
    end

    -- input registers
    local seenR = {}
    for _, id in ipairs(self.regIds or {}) do
        local r = nil
        if usePoll then
            local pr = scx.poll_register(id)
            if pr then r = { name = pr.name, power = pr.power } end
        elseif dl then
            local d = dl["InputRegisters"] and dl["InputRegisters"][id]
            if d then r = { name = d.name, power = d.power } end
        end
        if r then
            seenR[id] = true
            local p = prev.registers[id]
            if full or not p or p.name ~= r.name or p.power ~= r.power then
                reg[id] = r
                prev.registers[id] = { name = r.name, power = r.power }
            end
        end
    end
    for id in pairs(prev.registers) do
        if not seenR[id] then
            prev.registers[id] = nil
            if not full then reg[id] = false end
        end
    end

    state.keyboards = kbd
    state.displays = disp
    state.registers = reg
    return state
end

-- Async onUpdate: send and return immediately; the response (logs, errors,
-- display ops) is applied by SCX.pump() on a later tick. The game thread
-- never waits for the external LuaJIT/rendering work.
function SCXVM:_on_update(...)
    local n = select("#", ...)
    local callArgs = {}
    for i = 1, n do callArgs[i] = select(i, ...) end
    local ok, err = pcall(function()
        local scx = get_scx()
        if not scx then
            self:forceSetException("SCX bridge unavailable: " .. tostring(self.lastTransportErr))
            return
        end
        scx.pump()
        -- Host (re)started: our VM state in the external process is gone.
        -- Re-open the computer on the new host before ticking.
        if (scx.epoch or 0) ~= (self.epoch or 0) then
            self:_reopen()
            if self.exception.hasException then return end
        end
        if self.exception.hasException then return end
        if self.pendingCall then return end
        local id, serr = scx.send_async("call", {
            cid = self.cid,
            fn = "onUpdate",
            args = callArgs,
            state = self:_build_state(),
        }, function(res)
            self.pendingCall = false
            self:_absorb(res)
            if not res.ok then
                self.exception.hasException = true
                self.exception.errMsg = res.e or "SCX script error"
                if self._excLogged ~= self.exception.errMsg then
                    self._excLogged = self.exception.errMsg
                    pcall(function()
                        sm.log.warning("SCXVM", "cid=" .. tostring(self.cid) ..
                            " onUpdate error: " .. self.exception.errMsg)
                    end)
                end
            end
        end)
        if not id then
            -- Transient (host starting/restarting): retry on the next tick.
            -- Only report an error if the bridge stays unavailable.
            self.pendingCall = false
            self.transportFails = (self.transportFails or 0) + 1
            if self.transportFails > 120 then
                self:forceSetException("SCX bridge error: " .. tostring(serr))
            end
            return
        end
        self.transportFails = 0
        self.pendingCall = true
    end)
    if not ok then
        self:forceSetException("SCX _on_update error: " .. tostring(err))
    end
end

-- Make sure this computer exists on the currently connected host. If the
-- host process was restarted (new connection epoch), re-register it: fully
-- (reset+require+onLoad) when the computer was running, or just comp_open
-- when it was stopped. Returns true when the connection is up.
function SCXVM:_sync_host()
    local scx = get_scx()
    if not scx then return false end
    if self._inReopen or self._syncing then return true end
    self._syncing = true
    local ok = true
    if scx.ensure_connected then
        ok = scx.ensure_connected() == true
    end
    if ok then
        local ep = scx.epoch or 0
        -- epoch 0 means this VM never managed to comp_open (e.g. the world
        -- loaded before the host finished starting): register it as well.
        if ep ~= 0 and (self.epoch or 0) ~= ep then
            pcall(function()
                sm.log.info("SCXVMREC", "sync cid=" .. tostring(self.cid) ..
                    " epoch " .. tostring(self.epoch) .. "->" .. tostring(ep) ..
                    " started=" .. tostring(self.started))
            end)
            if self.started then
                self:_reopen()
            else
                self.epoch = ep
                self.pendingCall = false
                local res = self:_request("comp_open", {
                    cid = self.cid,
                    components = scx.build_components(self.classInstance),
                    files = scx.collect_files(self.mainCodeFS),
                }, 600)
                if not res or not res.ok then
                    self:forceSetException("SCX reconnect comp_open: " ..
                        tostring((res and res.e) or "failed"))
                end
            end
        end
    end
    self._syncing = false
    return ok
end

-- Re-register this computer on a freshly (re)started host after the TCP
-- connection was re-established (e.g. the watchdog restarted scx-host.exe).
function SCXVM:_reopen()
    local scx = get_scx()
    if not scx or self._inReopen then return end
    self._inReopen = true
    local function run()
        self.epoch = scx.epoch or 0
        self.pendingCall = false
        self.transportFails = 0
        self.exception = { hasException = false, errMsg = "" }
        self.pendingLogs = {}
        self._statePrev = nil
        self._stateFullNeeded = true
        self:_refresh_component_lists()
        local function fail(stage, res, err)
            self:forceSetException("SCX reconnect " .. stage .. ": " ..
                tostring(err or (res and res.e) or "failed"))
        end
        local components = scx.build_components(self.classInstance)
        local files = scx.collect_files(self.mainCodeFS)
        local res, err = self:_request("comp_open", {
            cid = self.cid, components = components, files = files,
        }, 600)
        if not res or not res.ok then fail("comp_open", res, err); return end
        if not self.started then
            -- Computer was powered off / not loaded: keep it registered only.
            return
        end
        local r2, e2 = self:_request("reset", {
            cid = self.cid, files = files, components = components,
        }, 600)
        if not r2 or not r2.ok then fail("reset", r2, e2); return end
        local r3, e3 = self:_request("require", { cid = self.cid, path = "/Main.lua" }, 5000)
        if not r3 or not r3.ok then fail("require", r3, e3); return end
        local r4, e4 = self:_request("call", { cid = self.cid, fn = "onLoad", args = {} }, 5000)
        if not r4 or not r4.ok then fail("onLoad", r4, e4); return end
    end
    local ok, err = pcall(run)
    self._inReopen = false
    if not ok then
        self:forceSetException("SCX reconnect error: " .. tostring(err))
    end
    pcall(function()
        local ex = self.exception.hasException
        sm.log.info("SCXVMREC", "reopen cid=" .. tostring(self.cid) ..
            " epoch=" .. tostring(self.epoch) .. " ok=" .. tostring(not ex) ..
            (ex and (" err=" .. tostring(self.exception.errMsg)) or ""))
    end)
end

-- ------------------------------------------------------------ LuaVM surface

function SCXVM:reset()
    self.exception = { hasException = false, errMsg = "" }
    self.started = false
    self._statePrev = nil
    self._stateFullNeeded = true
    self:_refresh_component_lists()
    local scx = get_scx()
    if not scx then
        self:forceSetException("SCX bridge unavailable: " .. tostring(self.lastTransportErr))
        return
    end
    -- If the host was restarted while this computer was toggling power,
    -- re-register it first so `reset` does not hit an "unknown computer".
    self:_sync_host()
    if self.exception.hasException then return end
    local res, err = self:_request("reset", {
        cid = self.cid,
        files = scx.collect_files(self.mainCodeFS),
        components = scx.build_components(self.classInstance),
    }, 600)
    if not res then
        self:forceSetException("SCX bridge error: " .. tostring(err))
    elseif not res.ok then
        self:forceSetException(res.e or "SCX reset failed")
    end
end

function SCXVM:require(path, filePath)
    self:_sync_host()
    if self.exception.hasException then
        error(self.exception.errMsg or "SCX reconnect error", 0)
    end
    local res, err = self:_request("require", {
        cid = self.cid, path = path,
    }, 5000)
    if not res then
        error("SCX bridge error: " .. tostring(err), 0)
    end
    if not res.ok then
        error(res.e or "require failed", 0)
    end
    self.started = true
    return true
end

function SCXVM:resyncFilesystems(mainCodeFS, byteCodeFS, encrypted, password)
    self.mainCodeFS = mainCodeFS
    self.byteCodeFS = byteCodeFS
    self.encrypted = encrypted
    self.password = password
end

function SCXVM:hasException()
    return self.exception.hasException
end

function SCXVM:clearException()
    self.exception.hasException = false
    self.exception.errMsg = ""
end

function SCXVM:getException()
    return self.exception.errMsg
end

function SCXVM:forceSetException(errMsg)
    self.exception.hasException = true
    self.exception.errMsg = tostring(errMsg)
    if self._excLogged ~= self.exception.errMsg then
        self._excLogged = self.exception.errMsg
        pcall(function()
            sm.log.warning("SCXVM", "cid=" .. tostring(self.cid) .. " exception: " ..
                self.exception.errMsg)
        end)
    end
end

function SCXVM:enableDebugInfo(enabled)
    self.debugInfoEnabled = enabled
end

function SCXVM:readPendingConsoleLogs()
    local logs = self.pendingLogs
    self.pendingLogs = {}
    return logs
end

function SCXVM:loadstring(code, env, bytecodeMode)
    error("SCXVM:loadstring is not available on the game side", 2)
end
