#!/usr/bin/env python3
"""Builds the SCX overlay for the installed ScrapComputers workshop mod.

Reads the pristine mod scripts, applies minimal patches to Computer.lua and
Display.lua, adds the SCX bridge/VM files and the auto-tool entry, and writes
an overlay tree into scx/mod-build (relative paths mirror the mod root).
Does not modify the workshop mod itself (see install_mod.ps1).
"""
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # Sc Analyse
SCX_DIR = os.path.join(ROOT, "scx")
SRC_MOD = os.environ.get("SCX_MOD_DIR", r"D:\SteamLibrary\steamapps\workshop\content\387990\3269912087")
BACKUP_MOD = os.path.join(SCX_DIR, "backup-workshop")
MOD_SRC = os.path.join(SCX_DIR, "mod-src")
BUILD = os.path.join(SCX_DIR, "mod-build")


def src_read(rel):
    """Read pristine source: prefer the one-time backup of patched files."""
    bak = os.path.join(BACKUP_MOD, rel)
    if os.path.isfile(bak):
        return read(bak)
    return read(os.path.join(SRC_MOD, rel))


def read(p):
    with open(p, "r", encoding="utf-8") as f:
        return f.read()


def write(rel, text):
    dst = os.path.join(BUILD, rel)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    with open(dst, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    print("wrote", rel, len(text))


def replace_once(text, old, new, label):
    count = text.count(old)
    if count != 1:
        raise SystemExit(f"[{label}] expected 1 match, got {count}: {old[:80]!r}")
    return text.replace(old, new, 1)


SCX_AUDIO_LUA = r'''
-- SCX: multiplayer audio (Steam P2P) + distance attenuation ------------------
-- Host computer: polls the host for an active net-audio session and tells
-- every player where the display (audio source) is; clients join the audio
-- stream over Steam P2P and fade its volume with distance from the display.
local SCX_AUDIO_MIN_DIST = 3
local SCX_AUDIO_MAX_DIST = 32

local function scx_audio_backend()
    local backend = sm.scrapcomputers and sm.scrapcomputers.backend
    local scx = backend and backend.scx
    if not scx then
        pcall(dofile, "$CONTENT_DATA/Scripts/Tools/Auto/SCXBridge.lua")
        backend = sm.scrapcomputers and sm.scrapcomputers.backend
        scx = backend and backend.scx
    end
    return scx
end

local function scx_audio_display_pos(self, did)
    local pos = self.shape and self.shape.worldPosition
    if not (did and self.interactable) then return pos end
    local ct = sm.interactable and sm.interactable.connectionType
    local flags = ct and (ct.compositeIO + ct.networkingIO + ct.computerIO) or nil
    if not flags then return pos end
    local function find(list)
        if not list then return nil end
        for _, it in pairs(list) do
            local sh = it.shape
            if sh and sh.id == did then return sh.worldPosition end
        end
        return nil
    end
    local ok, found = pcall(function()
        return find(self.interactable:getChildren(flags)) or find(self.interactable:getParents(flags))
    end)
    if ok and found then return found end
    return pos
end

function ComputerClass:sv_scxAudioNetTick()
    local scx = scx_audio_backend()
    if not (scx and scx.request) then return end
    local tick = sm.game.getServerTick()
    local activeish = self.sv.scxAudioNet ~= nil or self.sv.lastActive == true
    if self.sv.scxAudioNextPoll and tick < self.sv.scxAudioNextPoll then return end
    self.sv.scxAudioNextPoll = tick + (activeish and 1 or 20)
    local okq, res = pcall(scx.request, "player_net", { cid = self.shape.id }, 15)
    if not okq or type(res) ~= "table" then return end
    local st = self.sv.scxAudioNet
    local active = res.ok == true and res.active == true
    if active then
        local steamId = scx.steam_id and scx.steam_id()
        if steamId then
            local did = tonumber(res.display) or 0
            local delayMs = tonumber(res.delayMs) or -1
            local vol = tonumber(res.volume)
            if vol == nil then vol = 1 end
            if vol < 0 then vol = 0 elseif vol > 1 then vol = 1 end
            if not st then
                st = { host = tostring(steamId), cid = self.shape.id, did = did, delay = -1, vol = -1, nextTick = 0 }
                self.sv.scxAudioNet = st
                if scx.audio_host then pcall(scx.audio_host, true) end
            end
            st.host = tostring(steamId)
            st.did = did
            local changed = (st.delay ~= delayMs) or (math.abs((st.vol or -1) - vol) > 0.004)
            st.delay = delayMs
            st.vol = vol
            if changed or tick >= (st.nextTick or 0) then
                st.nextTick = tick + 60
                local pos = scx_audio_display_pos(self, did)
                local data = {
                    host = st.host, cid = st.cid, did = did, delay = delayMs, vol = vol,
                    x = pos and pos.x or 0, y = pos and pos.y or 0, z = pos and pos.z or 0,
                    minD = SCX_AUDIO_MIN_DIST, maxD = SCX_AUDIO_MAX_DIST,
                }
                for _, player in pairs(sm.player.getAllPlayers()) do
                    if sm.exists(player) then
                        pcall(self.network.sendToClient, self.network, player, "cl_scxAudioNet", data)
                    end
                end
            end
            return
        end
    end
    if st then
        self.sv.scxAudioNet = nil
        if scx.audio_host then pcall(scx.audio_host, false) end
        for _, player in pairs(sm.player.getAllPlayers()) do
            if sm.exists(player) then
                pcall(self.network.sendToClient, self.network, player, "cl_scxAudioNetStop", { cid = self.shape.id })
            end
        end
    end
end

function ComputerClass:sv_scxAudioPing(data, player)
    if player and sm.exists(player) then
        pcall(self.network.sendToClient, self.network, player, "cl_scxAudioPong", data)
    end
end

function ComputerClass:cl_scxAudioNet(data)
    if type(data) ~= "table" then return end
    local scx = scx_audio_backend()
    local aud = self.cl.scxAudioNet
    local tick = sm.game.getCurrentTick()
    if not aud then
        aud = { gain = -1, pingAt = nil, lastPingTick = -1000000000 }
        self.cl.scxAudioNet = aud
    end
    aud.host = tostring(data.host)
    aud.cid = tonumber(data.cid) or 0
    aud.did = tonumber(data.did) or 0
    aud.delay = tonumber(data.delay) or -1
    local vol = tonumber(data.vol)
    if vol == nil then vol = 1 end
    if vol < 0 then vol = 0 elseif vol > 1 then vol = 1 end
    aud.vol = vol
    aud.x = tonumber(data.x) or 0
    aud.y = tonumber(data.y) or 0
    aud.z = tonumber(data.z) or 0
    aud.minD = tonumber(data.minD) or SCX_AUDIO_MIN_DIST
    aud.maxD = tonumber(data.maxD) or SCX_AUDIO_MAX_DIST
    aud.lastSeen = tick
    if sm.isHost ~= true and scx and scx.audio_net_join then
        pcall(scx.audio_net_join, aud.host, aud.cid, aud.delay, aud.vol)
    end
end

function ComputerClass:cl_scxAudioNetStop(data)
    local aud = self.cl and self.cl.scxAudioNet
    local cid = type(data) == "table" and tonumber(data.cid) or nil
    if aud and cid and aud.cid ~= cid then return end
    self:cl_scxAudioStop()
end

function ComputerClass:cl_scxAudioStop()
    local aud = self.cl and self.cl.scxAudioNet
    if not aud then return end
    self.cl.scxAudioNet = nil
    local scx = scx_audio_backend()
    if sm.isHost ~= true and scx and scx.audio_net_leave then
        pcall(scx.audio_net_leave)
    end
    if scx and scx.audio_gain then pcall(scx.audio_gain, 1) end
end

function ComputerClass:cl_scxAudioPong(data)
    local aud = self.cl and self.cl.scxAudioNet
    if not aud or type(data) ~= "table" then return end
    local t0 = tonumber(data.t)
    if not t0 then return end
    local ticks = sm.game.getCurrentTick() - t0
    if ticks < 0 then ticks = 0 end
    local ms = math.floor(ticks * 16.67 + 0.5)
    local scx = scx_audio_backend()
    if scx and scx.audio_ping then pcall(scx.audio_ping, ms) end
    aud.pingAt = nil
end

function ComputerClass:cl_scxAudioTick()
    local aud = self.cl and self.cl.scxAudioNet
    if not aud then return end
    local tick = sm.game.getCurrentTick()
    if tick - (aud.lastSeen or 0) > 360 then
        self:cl_scxAudioStop()
        return
    end
    local scx = scx_audio_backend()
    if not scx then return end
    local g = 1
    local player = sm.localPlayer and sm.localPlayer.getPlayer()
    local ch = player and player.character
    if ch and sm.exists(ch) and ch.worldPosition then
        local p = ch.worldPosition
        local dx, dy, dz = p.x - aud.x, p.y - aud.y, p.z - aud.z
        local d = math.sqrt(dx * dx + dy * dy + dz * dz)
        local minD, maxD = aud.minD, aud.maxD
        if d <= minD then
            g = 1
        elseif d >= maxD then
            g = 0
        else
            local t = (maxD - d) / (maxD - minD)
            g = t * t * (3 - 2 * t)
        end
    end
    if math.abs(g - (aud.gain or -1)) > 0.02 and scx.audio_gain then
        aud.gain = g
        pcall(scx.audio_gain, g)
    end
    -- game-network latency for automatic client A/V sync
    if sm.isHost ~= true then
        if tick - (aud.lastPingTick or 0) >= 60 then
            aud.lastPingTick = tick
            aud.pingAt = tick
            pcall(function()
                self.network:sendToServer("sv_scxAudioPing", { t = tick })
            end)
        end
    end
end

'''


def patch_computer():
    rel = os.path.join("Scripts", "Computer", "Computer.lua")
    text = src_read(rel)
    text = replace_once(
        text,
        'dofile("./LuaVM/LuaVM.lua")\n',
        'dofile("./LuaVM/LuaVM.lua")\n\n-- SCX: external LuaJIT VM proxy (see Scripts/Computer/SCXVM.lua)\ndofile("./SCXVM.lua")\n',
        "Computer dofile SCXVM",
    )
    old_init = (
        "    self.sv.luaVM = LuaVM:init(storage.filesystem, storage.cachedBytecode, function ()\n"
        '        sm.scrapcomputers.sharedTable:forceSyncProperty(self.sv.storage, "cachedBytecode")\n'
        "    end, self, not storage.flags.stripDebugInfo, self.sv.encrypted)\n"
    )
    new_init = old_init.replace("LuaVM:init(", "SCXVM:init(")
    text = replace_once(text, old_init, new_init, "Computer SCXVM:init")

    text = replace_once(
        text,
        '                        local success, result = pcall(LuaVM.require, self.sv.luaVM, "/Main.lua", "/")\n',
        '                        local success, result = pcall(self.sv.luaVM.require, self.sv.luaVM, "/Main.lua", "/")\n',
        "Computer require call",
    )
    text = replace_once(
        text,
        "                            self.sv.luaVM:forceSetException(result:sub(63))\n",
        "                            self.sv.luaVM:forceSetException(result)\n",
        "Computer require error text",
    )
    # SCX: multiplayer audio (Steam P2P): server tick poll + client tick +
    # network handlers / distance attenuation helpers.
    text = replace_once(
        text,
        "function ComputerClass:server_onFixedUpdate()\n    sm.scrapcomputers.sharedTable:runTick(self)\n",
        "function ComputerClass:server_onFixedUpdate()\n    sm.scrapcomputers.sharedTable:runTick(self)\n    self:sv_scxAudioNetTick()\n",
        "Computer server audio tick",
    )
    text = replace_once(
        text,
        "    for _, func in pairs(self.cl.delayTick) do\n        func()\n    end\n    self.cl.delayTick = {}\n",
        "    for _, func in pairs(self.cl.delayTick) do\n        func()\n    end\n    self.cl.delayTick = {}\n\n    self:cl_scxAudioTick()\n",
        "Computer client audio tick",
    )
    text = replace_once(
        text,
        "sm.scrapcomputers.componentManager.toComponent(ComputerClass, nil, false, true, false, true)",
        SCX_AUDIO_LUA + "\nsm.scrapcomputers.componentManager.toComponent(ComputerClass, nil, false, true, false, true)",
        "Computer audio helpers",
    )
    write(rel, text)


def patch_display():
    rel = os.path.join("Scripts", "Display.lua")
    text = src_read(rel)

    # 1) server_onCreate: register display with SCX backend
    old = (
        "    sm.scrapcomputers.powerManager.updatePowerInstance(self.shape.id, self.data.scale / 10)\n"
        "end\n"
        "\n"
        "function DisplayClass:sv_replaceBuffer(tbl)\n"
    )
    new = (
        "    sm.scrapcomputers.powerManager.updatePowerInstance(self.shape.id, self.data.scale / 10)\n"
        "    -- SCX: register this display with the external renderer\n"
        "    if not (sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx) then\n"
        '        pcall(dofile, "$CONTENT_DATA/Scripts/Tools/Auto/SCXBridge.lua")\n'
        "    end\n"
        "    local scx = sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx\n"
        "    if scx then\n"
        "        self.sv.scx = true\n"
        "        scx.register_display(self.shape.id, self, {\n"
        "            width = self.data.width, height = self.data.height,\n"
        "            scale = self.data.scale,\n"
        "            isAircraftDisplay = self.data.isAircraftDisplay == true,\n"
        "            panelOffset = self.data.panelOffset,\n"
        "        })\n"
        "    end\n"
        "end\n"
        "\n"
        "function DisplayClass:sv_replaceBuffer(tbl)\n"
    )
    text = replace_once(text, old, new, "Display server_onCreate register")

    # 2) server_onDestroy: unregister
    old = (
        "function DisplayClass:server_onDestroy()\n"
        "    if sm.scrapcomputers.backend.cameraColorCache then\n"
        "        sm.scrapcomputers.backend.cameraColorCache[self.shape.id] = nil\n"
        "    end\n"
        "end\n"
    )
    new = (
        "function DisplayClass:server_onDestroy()\n"
        "    if sm.scrapcomputers.backend.cameraColorCache then\n"
        "        sm.scrapcomputers.backend.cameraColorCache[self.shape.id] = nil\n"
        "    end\n"
        "    if sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx then\n"
        "        sm.scrapcomputers.backend.scx.unregister_display(self.shape.id)\n"
        "    end\n"
        "end\n"
    )
    text = replace_once(text, old, new, "Display server_onDestroy unregister")

    # 3) server_onFixedUpdate: disable old buffer sending in SCX mode
    text = replace_once(
        text,
        "    if self_sv.allowUpdate or self_sv.autoUpdate then\n",
        "    if not self_sv.scx and (self_sv.allowUpdate or self_sv.autoUpdate) then\n",
        "Display disable old send",
    )
    # SCX outbox flush in Display's own server callback (network sends must
    # happen from this script context, not from the Computer script).
    old_flush = (
        "    local self_sv_buffer = self_sv.buffer\n"
        "    local self_sv_display = self_sv.display\n"
    )
    new_flush = (
        "    local self_sv_buffer = self_sv.buffer\n"
        "    local self_sv_display = self_sv.display\n"
        "    if self_sv.scx then\n"
        "        local scx = sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx\n"
        "        if scx and scx.outbox then\n"
        "            local q = scx.outbox[self.shape.id]\n"
        "            if q and #q > 0 then\n"
        "                scx.outbox[self.shape.id] = {}\n"
        "                for qi = 1, #q do\n"
        "                    self:sv_scxApplyBinary(q[qi])\n"
        "                end\n"
        "            end\n"
        "        end\n"
        "    end\n"
    )
    text = replace_once(text, old_flush, new_flush, "Display outbox flush")
    text = replace_once(
        text,
        "    if self_sv.synced and self_sv_buffer.syncBuffer then\n",
        "    if not self_sv.scx and self_sv.synced and self_sv_buffer.syncBuffer then\n",
        "Display disable old sync",
    )

    # 4) client_onCreate: mark SCX mode, init effect map
    old = (
        "        effect_setScale(self.cl.backPanel.effect, bgScale)\n"
        "\n"
        "        effect_start(self.cl.backPanel.effect)\n"
        "    end\n"
        "end\n"
    )
    new = (
        "        effect_setScale(self.cl.backPanel.effect, bgScale)\n"
        "\n"
        "        effect_start(self.cl.backPanel.effect)\n"
        "    end\n"
        "    self.cl.scxEnabled = true\n"
        "    self.cl.scxEffects = {}\n"
        "    self.cl.scxPool = {}\n"
        "    self.cl.scxNeedScene = true\n"
        "    if type(scx) == \"table\" and scx.screen_block_hex then\n"
        "        local okscr, errscr = pcall(function() self:scxSetupScreen() end)\n"
        "        if not okscr then pcall(sm.log.info, \"SCXSCR\", \"setup err=\" .. tostring(errscr)) end\n"
        "    end\n"
        "end\n"
    )
    text = replace_once(text, old, new, "Display client_onCreate scx init")

    # 5) client_onFixedUpdate: disable old host mp sync + old optimise loop;
    #    request a full scene once.
    old = "    if sm.isHost then\n        local self_sv = self.sv\n"
    new = (
        "    if sm.isHost and self.sv and not self.sv.hostPlayerId then\n"
        "        self.sv.hostPlayerId = player.id\n"
        "    end\n"
        "    if sm.isHost and not self_cl.scxEnabled then\n"
        "        local self_sv = self.sv\n"
    )
    text = replace_once(text, old, new, "Display disable old mp sync")

    old = "    if self_cl.hasUpdated then\n        self_cl.lastOptimise = self_cl.lastOptimise or clock\n"
    new = "    if not self_cl.scxEnabled and self_cl.hasUpdated then\n        self_cl.lastOptimise = self_cl.lastOptimise or clock\n"
    text = replace_once(text, old, new, "Display disable old optimise trigger")

    old = (
        "    if self_cl.clearTick and self_cl.clearTick + 1 <= currTick then\n"
        "        self.network:sendToServer(\"sv_setTouchData\", {nil, playerName})\n"
        "        self_cl.clearTick = nil\n"
        "    end\n"
    )
    new = (
        old
        + "    if self_cl.scxNeedScene then\n"
        "        self_cl.scxNeedScene = nil\n"
        "        self.network:sendToServer(\"sv_scxRequestFull\")\n"
        "    end\n"
        "    if self_cl.scxEnabled then self:scxClientTick() end\n"
    )
    text = replace_once(text, old, new, "Display client scene request")

    # 6) cl_setVisibility: also toggle SCX effects
    old = (
        "        -- if setHidden then\n"
        "        --     for _, effect in pairs(self_cl.pixel.stoppedEffects) do\n"
    )
    new = (
        "        if self_cl.scxEffects then\n"
        "            for _, effect in pairs(self_cl.scxEffects) do\n"
        "                if sm_exists(effect) then\n"
        "                    if setHidden then\n"
        "                        if effect_isPlaying(effect) then effect_stop(effect) end\n"
        "                    else\n"
        "                        if not effect_isPlaying(effect) then effect_start(effect) end\n"
        "                    end\n"
        "                end\n"
        "            end\n"
        "        end\n"
        "        if self_cl.scxScreen and self_cl.scxScreen.effect and sm_exists(self_cl.scxScreen.effect) then\n"
        "            local scrEffect = self_cl.scxScreen.effect\n"
        "            if setHidden then\n"
        "                if effect_isPlaying(scrEffect) then effect_stop(scrEffect) end\n"
        "            else\n"
        "                if not effect_isPlaying(scrEffect) then effect_start(scrEffect) end\n"
        "            end\n"
        "            pcall(sm.log.info, \"SCXSCR\", \"vis slot \" .. tostring(self_cl.scxScreen.slot) .. \" hidden=\" .. tostring(setHidden == true))\n"
        "        end\n"
        "\n"
        "        -- if setHidden then\n"
        "        --     for _, effect in pairs(self_cl.pixel.stoppedEffects) do\n"
    )
    text = replace_once(text, old, new, "Display cl_setVisibility scx effects")

    # 7) append SCX server/client helpers before component registration
    old = 'sm.scrapcomputers.componentManager.toComponent(DisplayClass, "Displays", true, nil, true)'
    helpers = r'''
-- =====================================================================
-- SCX: external renderer support (binary effect ops applied on clients)
-- =====================================================================

local function scx_u16(s, p)
    local a, b = string.byte(s, p, p + 1)
    if not b then return nil end
    return a + b * 256
end

local function scx_u32(s, p)
    local a, b, c, d = string.byte(s, p, p + 3)
    if not d then return nil end
    return a + b * 256 + c * 65536 + d * 16777216
end

-- Scrap Mechanic network strings are C strings: NUL bytes truncate them.
-- Binary blocks cross the network hex-encoded.
local function scx_hex_encode(s)
    if type(scx) == "table" and scx.hex_encode then
        return scx.hex_encode(s)
    end
    return (string.gsub(s, ".", function(c)
        return string.format("%02x", string.byte(c))
    end))
end

local function scx_hex_decode(h)
    if type(scx) == "table" and scx.hex_decode then
        local ok, res = pcall(scx.hex_decode, h)
        if ok and type(res) == "string" then return res end
    end
    return (string.gsub(h, "%x%x", function(byte)
        return string.char(tonumber(byte, 16))
    end))
end

local SCX_CHUNK = 24000

function DisplayClass:sv_scxSendBlock(player, hex)
    if #hex <= SCX_CHUNK then
        self.network:sendToClient(player, "cl_scxApplyOps", hex)
        return
    end
    local total = math.ceil(#hex / SCX_CHUNK)
    for i = 1, total do
        local part = string.sub(hex, (i - 1) * SCX_CHUNK + 1, i * SCX_CHUNK)
        self.network:sendToClient(player, "cl_scxApplyOps", "#C" .. i .. "/" .. total .. ":" .. part)
    end
end

function DisplayClass:sv_scxRequestFull(a, b)
    local scx = sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx
    if not scx then return end
    local player = b
    if not (player and player.id) then player = a end
    if not (player and player.id) then player = nil end
    self.sv.scxClients = self.sv.scxClients or {}
    if player then self.sv.scxClients[player.id] = player end
    local blocks, err = scx.scene_get(self.shape.id)
    if not blocks then return end
    if player then
        local hostId = self.sv and self.sv.hostPlayerId
        for bi = 1, #blocks do
            local block = blocks[bi]
            local done = false
            if hostId and player.id == hostId then
                done = self:sv_scxTryLocal(block)
            end
            if not done then
                self:sv_scxSendBlock(player, self:sv_scxEncodeBlock(block))
            end
        end
    end
end

-- Wire encoding for binary blocks: mirror frame blocks (magic "FXCS" at
-- bytes 5..8) use base91 (1.23x, ASCII-safe) when the native codec exists;
-- everything else keeps hex for legacy compatibility.
function DisplayClass:sv_scxEncodeBlock(block)
    local b5, b6, b7, b8 = string.byte(block, 5, 8)
    if b5 == 0x46 and b6 == 0x58 and b7 == 0x43 and b8 == 0x53
        and type(scx) == "table" and scx.b91_encode then
        local ok, enc = pcall(scx.b91_encode, block)
        if ok and type(enc) == "string" then
            return "~" .. enc
        end
    end
    return scx_hex_encode(block)
end

-- Host player lives in the same process as scxbridge.dll: apply the raw
-- mirror block straight into its GPU shadow (no base91/network/chunking).
function DisplayClass:sv_scxTryLocal(block)
    local cl = self.cl
    local scr = cl and cl.scxScreen
    if scr and scr.slot ~= nil and type(scx) == "table" and scx.screen_block_raw then
        local ok, res = pcall(scx.screen_block_raw, scr.slot, self.shape.id, block)
        if ok and res then return true end
    end
    return false
end

function DisplayClass:sv_scxApplyBinary(block)
    if not block then return end
    local hostId = self.sv and self.sv.hostPlayerId
    local payload = nil
    local function getPayload()
        if not payload then payload = self:sv_scxEncodeBlock(block) end
        return payload
    end
    local sent = 0
    local firstErr = nil
    local function sendTo(player)
        if not sm.exists(player) then return end
        if hostId and player.id == hostId and self:sv_scxTryLocal(block) then
            sent = sent + 1
            return
        end
        local ok, serr = pcall(self.sv_scxSendBlock, self, player, getPayload())
        if ok then sent = sent + 1 elseif not firstErr then firstErr = serr end
    end
    if self.sv.scxClients then
        for _, player in pairs(self.sv.scxClients) do sendTo(player) end
    end
    if sent == 0 then
        for _, player in pairs(sm_player_getAllPlayers()) do sendTo(player) end
    end
    if firstErr then
        pcall(sm.log.info, "SCXDISP", "broadcast err=" .. tostring(firstErr) .. " len=" .. tostring(#block))
    end
end

local SCX_TICK_BUDGET = 0.004
local SCX_TICK_MAX_OPS = 1500
local SCX_EAGER_OPS = 1300
local SCX_QUEUE_MAX_OPS = 24000
local SCX_POOL_MAX = 900

-- Incoming binary blocks are queued on the client and applied with a small
-- per-tick budget in scxClientTick, so a big scene update never stalls a game
-- tick. A full snapshot (starts with ClearAll) always replaces the queue.
function DisplayClass:cl_scxApplyOps(hexBlock)
    local self_cl = self.cl
    if type(hexBlock) ~= "string" or not self_cl then return end
    if string.sub(hexBlock, 1, 2) == "#C" then
        local idx, total, part = string.match(hexBlock, "^#C(%d+)/(%d+):(.*)$")
        if not idx then return end
        idx, total = tonumber(idx), tonumber(total)
        local rx = self_cl.scxRx
        if not rx or rx.total ~= total then
            rx = { total = total, parts = {}, got = 0 }
            self_cl.scxRx = rx
        end
        if not rx.parts[idx] then
            rx.parts[idx] = part
            rx.got = rx.got + 1
        end
        if rx.got < rx.total then return end
        local pieces = {}
        for i = 1, rx.total do pieces[i] = rx.parts[i] or "" end
        self_cl.scxRx = nil
        hexBlock = table.concat(pieces)
    end
    -- Mirror frame block encoded with base91 (prefixed with "~").
    if string.sub(hexBlock, 1, 1) == "~" then
        local scr = self.cl.scxScreen
        if not scr or not scr.slot then scr = self:scxSetupScreen() end
        if not scr then return end
        if type(scx) == "table" and scx.screen_block_b91 then
            local okb, resb = pcall(scx.screen_block_b91, scr.slot, self.shape.id, hexBlock)
            if not okb then
                pcall(sm.log.info, "SCXSCR", "apply b91 err=" .. tostring(resb))
            end
        end
        return
    end
    -- Mirror raster frame block? Bytes 5..8 are magic "FXCS" (0x53435846 LE).
    if string.sub(hexBlock, 9, 16) == "46584353" then
        local did = tonumber(string.sub(hexBlock, 7, 8), 16) * 16777216
            + tonumber(string.sub(hexBlock, 5, 6), 16) * 65536
            + tonumber(string.sub(hexBlock, 3, 4), 16) * 256
            + tonumber(string.sub(hexBlock, 1, 2), 16)
        if did ~= self.shape.id then return end
        local scr = self.cl.scxScreen
        if not scr or not scr.slot then scr = self:scxSetupScreen() end
        if not scr then return end
        if type(scx) == "table" and scx.screen_block_hex then
            local okb, resb = pcall(scx.screen_block_hex, scr.slot, hexBlock)
            if not okb then
                pcall(sm.log.info, "SCXSCR", "apply err=" .. tostring(resb))
            end
        end
        return
    end
    local block = scx_hex_decode(hexBlock)
    local did = scx_u32(block, 1)
    if did ~= self.shape.id then return end
    local count = scx_u32(block, 5)
    if not count then return end
    local jobs = self_cl.scxJobs
    if not jobs then jobs = {}; self_cl.scxJobs = jobs end
    local pendingOps = self_cl.scxPendingOps or 0
    local isFull = (string.byte(block, 9) == 3)
    if isFull then
        jobs = {}
        self_cl.scxJobs = jobs
        pendingOps = 0
    elseif pendingOps + count > SCX_QUEUE_MAX_OPS then
        self_cl.scxJobs = nil
        self_cl.scxPendingOps = 0
        local now = os.clock()
        if not self_cl.scxResyncClock or now - self_cl.scxResyncClock > 2 then
            self_cl.scxResyncClock = now
            self.network:sendToServer("sv_scxRequestFull")
        end
        return
    end
    jobs[#jobs + 1] = { block = block, pos = 9, left = count }
    self_cl.scxPendingOps = pendingOps + count
    -- Normal frames (windows, dragging, terminal) are applied right
    -- away exactly like before, so they never appear torn across ticks. Only
    -- huge blocks (> SCX_EAGER_OPS) are spread over ticks with a budget.
    if count <= SCX_EAGER_OPS and #jobs == 1 then
        self:scxClientTick(true)
    end
end

-- Applies queued ops within a tight time budget per client tick and skips
-- effect API calls for properties that did not change (geometry / colour).
function DisplayClass:scxClientTick(eager)
    local self_cl = self.cl
    if not self_cl then return end
    local jobs = self_cl.scxJobs
    if not jobs or #jobs == 0 then return end
    local effects = self_cl.scxEffects
    if not effects then effects = {}; self_cl.scxEffects = effects end
    local pool = self_cl.scxPool
    if not pool then pool = {}; self_cl.scxPool = pool end
    local geom = self_cl.scxGeom
    if not geom then geom = {}; self_cl.scxGeom = geom end
    local colorCache = self_cl.scxColorCache
    if not colorCache then colorCache = {}; self_cl.scxColorCache = colorCache end

    local widthScale = self_cl.display.widthScale
    local heightScale = self_cl.display.heightScale
    local pixel_scale = self_cl.pixel.pixelScale
    local pixel_scale_y = pixel_scale.y
    local pixel_scale_z = pixel_scale.z
    local pixelDepth = self.data.panelOffset and self.data.panelOffset + 0.001 or 0.116
    local isHidden = self_cl.display.isHidden or self_cl.display.userHidden
    local backPanel = self_cl.backPanel
    local inv255 = 1 / 255
    local borderMul = pixelBorderMultiplier
    local isAircraft = self.data.isAircraftDisplay

    local function colorFor(cid)
        local c = colorCache[cid]
        if not c then
            local r = math_floor(cid / 65536) % 256
            local g = math_floor(cid / 256) % 256
            local b = cid % 256
            c = sm_color_new(r * inv255, g * inv255, b * inv255)
            colorCache[cid] = c
        end
        return c
    end

    local deadline = eager and math.huge or (os.clock() + SCX_TICK_BUDGET)
    local maxOps = eager and (SCX_EAGER_OPS + 16) or SCX_TICK_MAX_OPS
    local opsDone = 0
    local pendingOps = self_cl.scxPendingOps or 0

    while opsDone < maxOps do
        local job = jobs[1]
        if not job then break end
        if not eager and opsDone > 0 and bit_band(opsDone, 7) == 0 and os.clock() >= deadline then break end
        local block = job.block
        local pos = job.pos
        local op = string_byte(block, pos)
        if op == 1 then
            local eid = scx_u32(block, pos + 1)
            local x = scx_u16(block, pos + 5)
            local y = scx_u16(block, pos + 7)
            local sx = scx_u16(block, pos + 9)
            local sy = scx_u16(block, pos + 11)
            local cid = scx_u32(block, pos + 13)
            pos = pos + 17
            if eid and x and y and sx and sy and cid then
                local effect = effects[eid]
                local st = geom[eid]
                if not effect then
                    local n = #pool
                    if n > 0 then
                        effect = pool[n]
                        pool[n] = nil
                    else
                        effect = sm_effect_createEffect(pixelEffect, self.interactable)
                    end
                    effects[eid] = effect
                    st = nil
                end
                if not st then
                    st = {}
                    geom[eid] = st
                end
                local needGeom = (st.x ~= x or st.y ~= y or st.sx ~= sx or st.sy ~= sy)
                local needColor = (st.cid ~= cid)
                if needGeom then
                    local scaleY = pixel_scale_y * sy
                    local scaleX = pixel_scale_z * sx
                    local centerX = x - 1 + (sx - 1) * 0.5
                    local centerY = y - 1 + (sy - 1) * 0.5
                    effect_setScale(effect,
                        sm_vec3_new(0, scaleY + borderMul * pixel_scale_y, scaleX + borderMul * pixel_scale_z))
                    local xPos = widthScale * -0.5 + pixel_scale_z * 0.5 + 0.02 + centerX * pixel_scale_z
                    local yPos = heightScale * -0.5 + pixel_scale_y * 0.5 + 0.02 + centerY * pixel_scale_y
                    effect_setOffsetPosition(effect, sm_vec3_new(pixelDepth, yPos, xPos))
                    st.x, st.y, st.sx, st.sy = x, y, sx, sy
                end
                if needColor or needGeom then
                    effect_setParameter(effect, "color", colorFor(cid))
                    st.cid = cid
                end
                if needGeom and not isHidden and not effect_isPlaying(effect) then
                    effect_start(effect)
                end
            end
        elseif op == 2 then
            local eid = scx_u32(block, pos + 1)
            pos = pos + 5
            local effect = eid and effects[eid]
            if effect then
                effect_stop(effect)
                if #pool < SCX_POOL_MAX then pool[#pool + 1] = effect else effect_destroy(effect) end
                effects[eid] = nil
                geom[eid] = nil
            end
        elseif op == 3 then
            pos = pos + 1
            for _, effect in pairs(effects) do
                effect_stop(effect)
                if #pool < SCX_POOL_MAX then pool[#pool + 1] = effect else effect_destroy(effect) end
            end
            effects = {}
            self_cl.scxEffects = effects
            geom = {}
            self_cl.scxGeom = geom
        elseif op == 4 then
            local cid = scx_u32(block, pos + 1)
            pos = pos + 5
            if cid and not isAircraft and backPanel and backPanel.effect then
                effect_setParameter(backPanel.effect, "color", colorFor(cid))
                backPanel.currentColor = cid
            end
        else
            pos = pos + 1
        end
        job.pos = pos
        job.left = job.left - 1
        opsDone = opsDone + 1
        pendingOps = pendingOps - 1
        if job.left <= 0 then table.remove(jobs, 1) end
    end
    if pendingOps < 0 then pendingOps = 0 end
    if #jobs == 0 then
        self_cl.scxJobs = nil
        self_cl.scxPendingOps = 0
    else
        self_cl.scxPendingOps = pendingOps
    end
end

-- Mirror screen: one textured quad effect per display, bound to a unique
-- slot (SCXScreen_0..15). All clients get the same slot effect set; the
-- DLL maps each slot's placeholder texture to its GPU texture.
local SCX_SCREEN_MAX = 16

function DisplayClass:scxSetupScreen()
    local self_cl = self.cl
    if type(self_cl) ~= "table" then return nil end
    if self_cl.scxScreen then return self_cl.scxScreen end
    local bscx = sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx
    if type(bscx) ~= "table" or type(scx) ~= "table" or not scx.screen_block_hex then return nil end
    local used = bscx._screenSlots
    if type(used) ~= "table" then used = {}; bscx._screenSlots = used end
    local id = self.shape.id
    local slot = nil
    for i = 0, SCX_SCREEN_MAX - 1 do
        local owner = used[i]
        if owner == nil or owner == id then slot = i; break end
    end
    if slot == nil then return nil end
    used[slot] = id
    local okc, eff = pcall(sm_effect_createEffect, "ScrapComputers - SCXScreen_" .. slot, self.interactable)
    if not okc or not eff then
        if used[slot] == id then used[slot] = nil end
        pcall(sm.log.info, "SCXSCR", "effect create failed slot=" .. tostring(slot) .. " err=" .. tostring(eff))
        return nil
    end
    local W, H = self.data.width, self.data.height
    local widthScale = self_cl.display.widthScale
    local heightScale = self_cl.display.heightScale
    local ps = self_cl.pixel.pixelScale
    local pDepth = self.data.panelOffset and self.data.panelOffset + 0.001 or 0.116
    local centerX = (W - 1) * 0.5
    local centerY = (H - 1) * 0.5
    effect_setScale(eff, sm_vec3_new(0, ps.y * H + pixelBorderMultiplier * ps.y, ps.z * W + pixelBorderMultiplier * ps.z))
    local xPos = widthScale * -0.5 + ps.z * 0.5 + 0.02 + centerX * ps.z
    local yPos = heightScale * -0.5 + ps.y * 0.5 + 0.02 + centerY * ps.y
    effect_setOffsetPosition(eff, sm_vec3_new(pDepth + 0.002, yPos, xPos))
    effect_start(eff)
    local scr = { slot = slot, effect = eff }
    self_cl.scxScreen = scr
    if scx.screen_reset then pcall(scx.screen_reset, slot) end
    pcall(sm.log.info, "SCXSCR", "slot " .. tostring(slot) .. " " .. tostring(W) .. "x" .. tostring(H))
    return scr
end

function DisplayClass:client_onDestroy()
    local self_cl = self.cl
    local scr = self_cl and self_cl.scxScreen
    if scr then
        local bscx = sm.scrapcomputers.backend and sm.scrapcomputers.backend.scx
        if type(bscx) == "table" and type(bscx._screenSlots) == "table" then
            if bscx._screenSlots[scr.slot] == self.shape.id then
                bscx._screenSlots[scr.slot] = nil
            end
        end
        self_cl.scxScreen = nil
    end
end

'''
    text = replace_once(text, old, helpers + old, "Display append SCX helpers")
    write(rel, text)


def patch_camera():
    rel = os.path.join("Scripts", "Camera.lua")
    text = src_read(rel)

    old = """    if not self.rayData[displayId] then
        self.rayData[displayId] = {
            sliceIndex = 1,
            raycastPreCache = {},
            cachedCoordinates = {},
            cachedColors = {},
            cachedShadows = {},
            screenSection = 0,
            totalSlices = math.ceil(width / sliceWidth)
        }
    end"""
    new = """    if not self.rayData[displayId] then
        self.rayData[displayId] = {
            sliceIndex = 1,
            raycastPreCache = {},
            raycastResultCache = {},
            cachedCoordinates = {},
            cachedColors = {},
            cachedShadows = {},
            screenSection = 0,
            totalSlices = math.ceil(width / sliceWidth)
        }
    end"""
    text = replace_once(text, old, new, "Camera rayData result cache")

    old = """    if rayData.raycastPreCache[rayData.screenSection] then
        return sm_physics_multicast(rayData.raycastPreCache[rayData.screenSection]),
               rayData.cachedCoordinates[rayData.screenSection]
    end"""
    new = """    if rayData.raycastPreCache[rayData.screenSection] then
        -- SCX: reuse the cached multicast results for this slice instead of
        -- raycasting the whole slice again on every loop (big FPS saver on a
        -- static scene; the cache is dropped when the camera moves/changes).
        if rayData.raycastResultCache[rayData.screenSection] then
            return rayData.raycastResultCache[rayData.screenSection],
                   rayData.cachedCoordinates[rayData.screenSection]
        end
        local cachedResults = sm_physics_multicast(rayData.raycastPreCache[rayData.screenSection])
        rayData.raycastResultCache[rayData.screenSection] = cachedResults
        return cachedResults, rayData.cachedCoordinates[rayData.screenSection]
    end"""
    text = replace_once(text, old, new, "Camera reuse raycast results")

    old = """    rayData.raycastPreCache[rayData.screenSection] = rays
    rayData.cachedCoordinates[rayData.screenSection] = coordinateTbl

    return sm_physics_multicast(rays), coordinateTbl
end"""
    new = """    rayData.raycastPreCache[rayData.screenSection] = rays
    rayData.cachedCoordinates[rayData.screenSection] = coordinateTbl
    local firstResults = sm_physics_multicast(rays)
    rayData.raycastResultCache[rayData.screenSection] = firstResults

    return firstResults, coordinateTbl
end"""
    text = replace_once(text, old, new, "Camera cache first raycast results")

    old = """function CameraClass:cl_sv_clearCache(displayId)
    if displayId then
        self.rayData[displayId].raycastPreCache = {}
        self.rayData[displayId].cachedCoordinates = {}
    else
        for _, data in pairs(self.rayData) do
            data.raycastPreCache = {}
            data.cachedCoordinates = {}
        end
    end
end"""
    new = """function CameraClass:cl_sv_clearCache(displayId)
    self.__scxProbeCache = {}
    self.__scxProbeRays = {}
    if displayId then
        self.rayData[displayId].raycastPreCache = {}
        self.rayData[displayId].raycastResultCache = {}
        self.rayData[displayId].cachedCoordinates = {}
    else
        for _, data in pairs(self.rayData) do
            data.raycastPreCache = {}
            data.raycastResultCache = {}
            data.cachedCoordinates = {}
        end
    end
end"""
    text = replace_once(text, old, new, "Camera clear result cache")

    old = """            self.drawData.raycastFilter = raycastFilter
            self.sv.drawDataUpdate = true
        end
    }
end"""
    new = """            self.drawData.raycastFilter = raycastFilter
            self.sv.drawDataUpdate = true
        end,

        -- SCX: raycast one slice and return packed 16-byte ray records as hex
        -- for the host process (Rust) to colourise and draw. Cached per slice
        -- until the camera moves or its settings change.
        __scxProbe = function(width, height, sliceStart, sliceWidth, refresh)
            local cache = self.__scxProbeCache
            if not cache then cache = {}; self.__scxProbeCache = cache end
            local key = width .. ":" .. height .. ":" .. sliceStart .. ":" .. sliceWidth
            local time = sm_game_getTimeOfDay()
            local cached = cache[key]
            if cached and not refresh then
                if type(scx) == "table" and scx.hex_encode then
                    return time, scx.hex_encode(cached)
                end
                return time, ""
            end
            local rayCache = self.__scxProbeRays
            if not rayCache then rayCache = {}; self.__scxProbeRays = rayCache end
            local rc = rayCache[key]
            local rayTbl, coordX, coordY, idx
            if rc then
                rayTbl, coordX, coordY, idx = rc[1], rc[2], rc[3], rc[4]
            else
                local aspectRatio = width / height
                local position = self.shape.worldPosition + self.shape.up * 0.125
                local rotation = self.shape.worldRotation
                local tanHalfFovX = math.tan(self.drawData.fov / 2)
                local tanHalfFovY = tanHalfFovX / aspectRatio
                local range = self.drawData.range
                local filter = self.drawData.raycastFilter
                rayTbl = {}
                coordX = {}
                coordY = {}
                idx = 0
                for y = 1, height do
                    local y1 = (2 * (y - 0.5) / height - 1) * tanHalfFovY
                    for x = 1, sliceWidth do
                        local screenX = sliceStart + x - 1
                        local x1 = (2 * (screenX - 0.5) / width - 1) * tanHalfFovX
                        local direction = sm_vec3_normalize(rotation * sm_vec3_new(-x1, -y1, 1))
                        idx = idx + 1
                        rayTbl[idx] = {
                            type = "ray",
                            startPoint = position,
                            endPoint = position + direction * range,
                            mask = filter,
                        }
                        coordX[idx] = screenX
                        coordY[idx] = y
                    end
                end
                rayCache[key] = { rayTbl, coordX, coordY, idx }
            end
            local results = sm_physics_multicast(rayTbl)
            local parts = {}
            local function clamp255(v)
                local n = math_floor(v * 255 + 0.5)
                if n < 0 then return 0 elseif n > 255 then return 255 end
                return n
            end
            local function i16(v)
                local n = math_floor(v * 32767 + 0.5)
                if n < -32767 then n = -32767 elseif n > 32767 then n = 32767 end
                if n < 0 then n = n + 65536 end
                return n % 256, math_floor(n / 256)
            end
            for i = 1, idx do
                local data = results[i]
                local hit, res = data[1], data[2]
                local kind, mat, cr, cg, cb = 0, 0, 0, 0, 0
                local nx, ny, nz = 0, 0, 1
                if hit then
                    local rtype = res.type
                    local normal = res.normalWorld
                    nx, ny, nz = normal.x, normal.y, normal.z
                    if rtype == "terrainSurface" or rtype == "terrainAsset" then
                        kind = (rtype == "terrainSurface") and 1 or 2
                        local point = res.pointWorld
                        local pkey = formatVec(point)
                        local m = groundMaterialCache[pkey]
                        if not m then
                            m = sm_physics_getGroundMaterial(point)
                            groundMaterialCache[pkey] = m
                        end
                        if m == "Sand" then mat = 1
                        elseif m == "Dirt" then mat = 2
                        elseif m == "Grass" then mat = 3
                        elseif m == "Rock" then mat = 4
                        else mat = 0 end
                    elseif rtype == "body" then
                        kind = 3
                        local col = res:getShape().color
                        cr, cg, cb = clamp255(col.r), clamp255(col.g), clamp255(col.b)
                    elseif rtype == "joint" then
                        kind = 4
                        local col = res:getJoint().color
                        cr, cg, cb = clamp255(col.r), clamp255(col.g), clamp255(col.b)
                    elseif rtype == "limiter" then
                        kind = 5
                    elseif rtype == "lift" then
                        kind = 6
                    elseif rtype == "character" then
                        kind = 7
                    elseif rtype == "harvestable" then
                        kind = 8
                    else
                        kind = 9
                    end
                end
                local n1a, n1b = i16(nx)
                local n2a, n2b = i16(ny)
                local n3a, n3b = i16(nz)
                local x, y = coordX[i], coordY[i]
                parts[i] = string.char(
                    kind, mat, cr, cg, cb, 0,
                    n1a, n1b, n2a, n2b, n3a, n3b,
                    x % 256, math_floor(x / 256), y % 256, math_floor(y / 256))
            end
            local bin = table.concat(parts)
            cache[key] = bin
            if type(scx) == "table" and scx.hex_encode then
                return time, scx.hex_encode(bin)
            end
            return time, ""
        end
    }
end"""
    text = replace_once(text, old, new, "Camera scx probe")
    write(rel, text)


def patch_toolset():
    rel = os.path.join("Tools", "Database", "ToolSets", "main.toolset")
    text = src_read(rel)
    anchor = '"script": { "class": "GameHookClass", "file": "$CONTENT_DATA/Scripts/Tools/Auto/GameHook.lua" }'
    idx = text.find(anchor)
    if idx < 0:
        raise SystemExit("toolset anchor not found")
    end_marker = "\n\t\t}"
    end_entry = text.find(end_marker, idx)
    if end_entry < 0:
        raise SystemExit("toolset entry end not found")
    insert_at = end_entry + len(end_marker)
    entry = (
        ',\n\t\t{ // SCX BRIDGE (external LuaJIT host)\n'
        '\t\t\t"uuid": "5c1b7a2e-9d7e-4f3a-9f0e-1a2b3c4d5e6f",\n'
        '\t\t\t"showInInventory": false,\n'
        '\t\t\t"autoTool": true,\n'
        '\t\t\t"script": { "class": "SCXBridgeClass", "file": "$CONTENT_DATA/Scripts/Tools/Auto/SCXBridge.lua" }\n'
        '\t\t}'
    )
    text = text[:insert_at] + entry + text[insert_at:]
    write(rel, text)


def copy_mod_src():
    for dirpath, _, files in os.walk(MOD_SRC):
        for name in files:
            src = os.path.join(dirpath, name)
            rel = os.path.relpath(src, MOD_SRC)
            dst = os.path.join(BUILD, rel)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            shutil.copyfile(src, dst)
            print("copied", rel)


SCREEN_SRC = os.path.join(SCX_DIR, "screen-src")


def patch_screen_assets():
    """Mirror-screen assets: renderable .rend + SCXScreen effect + placeholder
    texture, and registers SCXScreen.json in the mod's effectsets.json."""
    # 1) copy raw assets (binary-safe)
    for dirpath, _, files in os.walk(SCREEN_SRC):
        for name in files:
            src = os.path.join(dirpath, name)
            rel = os.path.relpath(src, SCREEN_SRC)
            if rel.replace("\\", "/") == "Effects/Database/EffectSets/SCXScreen.json":
                continue  # handled by write below (text)
            dst = os.path.join(BUILD, rel)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            shutil.copyfile(src, dst)
            print("copied", rel)
    eff = read(os.path.join(SCREEN_SRC, "Effects", "Database", "EffectSets", "SCXScreen.json"))
    write(os.path.join("Effects", "Database", "EffectSets", "SCXScreen.json"), eff)
    # 2) register the effectset in effectsets.json
    rel = os.path.join("Effects", "Database", "effectsets.json")
    text = src_read(rel)
    if "SCXScreen.json" not in text:
        anchor_txt = '"$CONTENT_DATA/Effects/Database/EffectSets/Pixels.json"'
        idx = text.find(anchor_txt)
        if idx < 0:
            raise SystemExit("effectsets.json anchor not found")
        line_end = text.find("\n", idx)
        if line_end < 0:
            line_end = idx + len(anchor_txt)
        insert = '\n\t\t"$CONTENT_DATA/Effects/Database/EffectSets/SCXScreen.json",'
        text = text[:line_end] + insert + text[line_end:]
    write(rel, text)


def main():
    if os.path.isdir(BUILD):
        shutil.rmtree(BUILD)
    os.makedirs(BUILD)
    copy_mod_src()
    patch_computer()
    patch_display()
    patch_camera()
    patch_toolset()
    patch_screen_assets()
    print("patch_mod: OK ->", BUILD)


if __name__ == "__main__":
    main()
