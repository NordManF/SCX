-- ============================================================================
-- SCX ULTIMATE COMPONENT TEST
-- Paste into a Computer's /Main.lua and press Run.
-- Required: a Display. Everything else is optional (absent -> SKIP).
-- Results are shown paged on the display, printed to the editor console
-- and (if connected) sent to a Terminal. Pages auto-advance; a key press or
-- a touch on any display also advances the page.
-- ============================================================================

local displays = sc.getDisplays()
assert(displays and #displays > 0, "Connect a Display to run the test")

local screen = displays[1]
local multiNote = "SKIP (1 display)"
if #displays > 1 then
  local ok, m = pcall(sc.multidisplay.new, displays, #displays, 1)
  if ok and m then
    screen = m
    multiNote = "OK (" .. #displays .. " displays)"
  else
    multiNote = "FAIL: " .. tostring(m)
  end
end
local W, H = screen.getDimensions()

local results = {}
local nok, nfail, nskip = 0, 0, 0

local function add(name, status, detail)
  results[#results + 1] = { name = name, status = status, detail = detail or "" }
  if status == "OK" then nok = nok + 1
  elseif status == "FAIL" then nfail = nfail + 1
  else nskip = nskip + 1 end
end

local function T(name, fn)
  local ok, res = pcall(fn)
  if ok then
    if res == "SKIP" then
      add(name, "SKIP", "")
    elseif res == false then
      add(name, "FAIL", "")
    else
      add(name, "OK", (type(res) == "string" and res) or "")
    end
  else
    local e = tostring(res):gsub("^.-%]:%d+:%s*", "")
    add(name, "FAIL", e)
  end
end

-- ---------------------------------------------------------------- module tests
local function module_tests()
  T("color", function()
    local c = sc.color.random0to1()
    assert(c and c.r >= 0 and c.r <= 1)
    local m = sc.color.new(1, 0, 0) + sc.color.new(0, 1, 0)
    assert(m.r == 1 and m.g == 1 and m.b == 0)
    return "rand+add"
  end)
  T("vec3", function()
    local a = sm.vec3.new(2, 4, 6) / 2
    assert(a.x == 1 and a.y == 2 and a.z == 3)
    local b = sm.vec3.one() * 3
    assert(b.x == 3 and b.y == 3 and b.z == 3)
    local r = sm.vec3.new(1, 0, 0):rotateY(math.pi / 2)
    assert(math.abs(r.x) < 1e-6 and math.abs(r.z + 1) < 1e-6)
    assert(sm.vec3.new(1, 0, 0):dot(sm.vec3.new(0, 1, 0)) == 0)
    return "add/mul/div/rot/dot"
  end)
  T("vec2", function()
    local v = sc.vec2.new(3, 4)
    assert(v:length() == 5)
    return "len=5"
  end)
  T("coroutine", function()
    local co = coroutine.wrap(function(a)
      local b = coroutine.yield(a + 1)
      return b * 2
    end)
    return co(10) .. "," .. co(21)
  end)
  T("perf", function()
    local m = sc.perf.mem_kb()
    sc.perf.reset_peak()
    local p = sc.perf.peak_kb()
    assert(m > 0 and p > 0 and type(sc.perf.cpu_ms()) == "number")
    return string.format("%.0f KB", m)
  end)
  T("net.self", function()
    sc.net.send("scx_ultimate_self", { x = 1 })
    assert(sc.net.recv("scx_ultimate_self") == nil)
    return "isolated"
  end)
  T("json", function()
    local s = sc.json.toString({ a = 1, b = "x", arr = { 1, 2 } })
    assert(type(s) == "string")
    local t = sc.json.toTable('{"x":5,"y":"z"}')
    assert(t.x == 5 and t.y == "z")
    return "encode/decode"
  end)
  T("base64", function()
    local e = sc.base64.encode("hello world!")
    assert(sc.base64.decode(e) == "hello world!")
    return e
  end)
  T("base91", function()
    local e = sc.base91.encode("hello 123")
    assert(sc.base91.decode(e) == "hello 123")
    return #e .. "B"
  end)
  T("lz4", function()
    local src = string.rep("abc123", 200)
    local enc = sc.lz4.encode(src)
    assert(sc.lz4.decode(enc) == src)
    assert(#enc < #src)
    return "roundtrip"
  end)
  T("md5", function()
    assert(sc.md5.sumhexa("hello") == "5d41402abc4b2a76b9719d911017c592")
    return "sumhexa"
  end)
  T("sha256", function()
    assert(sc.sha256.encode("hello") ==
      "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
    return "encode"
  end)
  T("aes256", function()
    local enc = sc.aes256.encrypt("pass1234", "secret data!", sc.aes256.AES256, sc.aes256.CBCMODE)
    local dec = sc.aes256.decrypt("pass1234", enc, sc.aes256.AES256, sc.aes256.CBCMODE)
    assert(dec == "secret data!")
    return "roundtrip"
  end)
  T("qrcode", function()
    local px = sc.qrcode.generate("hello", 1)
    assert(type(px) == "table" and #px > 100)
    return #px .. " px"
  end)
  T("bitstream", function()
    local bs = sc.bitstream.new()
    bs:writeUIntBE(0x1234, 16)
    bs:writeUIntLE(0x56, 16)
    bs:writeBits(5, 3)
    local rd = sc.bitstream.new(bs:tostring())
    assert(rd:readUIntBE(16) == 0x1234 and rd:readUIntLE(16) == 0x56 and rd:readBits(3) == 5)
    return "BE/LE/bits"
  end)
  T("kwc", function()
    local kwc = sc.keywordCompression or sc.kwc
    if not kwc then return "SKIP" end
    local src = string.rep("local x = 1; ", 20)
    local enc = kwc.compress(src)
    assert(kwc.decompress(enc) == src)
    return #src .. "->" .. #enc
  end)
  T("table", function()
    local m = sc.table.merge({ x = 1, nested = { a = 1 } }, { y = 2, nested = { b = 2 } })
    local c = sc.table.clone(m)
    assert(c.x == 1 and c.y == 2 and sc.table.getTableSize(c) == 3)
    local r = sc.table.reverse({ 10, 20, 30 })
    assert(r[1] == 30 and r[3] == 10)
    return "merge/clone/reverse"
  end)
  T("util", function()
    assert(sc.util.positiveModulo(-1, 5) == 4)
    assert(sc.util.round(1.567, 2) == 1.57)
    assert(sc.util.mapValue(5, 0, 10, 0, 100) == 50)
    return "mod/round/map"
  end)
  T("string/utf8", function()
    local parts = sc.string.splitString("abcdefg", 3)
    assert(#parts == 3 and parts[1] == "abc" and parts[3] == "g")
    assert(sc.utf8.getStringSize("hello") == 5 and sc.utf8.getCharacterAt("abc", 2) == "b")
    return "split/utf8"
  end)
  T("time", function()
    local s, m, h = sc.time.formatEpoch(3600)
    assert(h == 1 and m == 0)
    return "formatEpoch"
  end)
  T("audio", function()
    local names = sc.audio.getAudioNames()
    assert(#names > 0 and sc.audio.audioExists(names[1]))
    return #names .. " sounds"
  end)
  T("syntax", function()
    local toks = sc.syntax.tokenize("local x = 1")
    assert(type(toks) == "table" and #toks > 0)
    local hl = sc.syntax.highlightCode("local x = 1")
    assert(type(hl) == "string" and #hl > 0)
    return #toks .. " toks"
  end)
  T("font", function()
    local names = sc.font.getFontNames()
    assert(#names > 0)
    local f = sc.font.getFont("Lexis")
    assert(f and f.fontWidth > 0 and f.fontHeight > 0)
    return #names .. " fonts, Lexis " .. f.fontWidth .. "x" .. f.fontHeight
  end)
  T("example", function()
    local n = sc.example.getTotalExamples()
    local list = sc.example.getExamples()
    assert(n > 0 and type(list) == "table" and #list == n)
    return n .. " examples"
  end)
  T("language", function()
    local lang = sc.language.getSelectedLanguage()
    local n = sc.language.getTotalLanguages()
    assert(type(lang) == "string" and n > 0)
    return lang .. ", " .. n
  end)
  T("config", function()
    local names = sc.config.getConfigNames()
    local n = sc.config.getTotalConfigurations()
    assert(type(names) == "table" and n >= #names and n > 0)
    local cfg = sc.config.getConfigByIndex(1)
    assert(type(cfg) == "table")
    return n .. " configs"
  end)
  T("virtualdisplay", function()
    local vd = sc.virtualdisplay.new(16, 16)
    vd.clear("000000")
    vd.drawFilledRect(1, 1, 4, 4, "FF0000")
    local px = vd.render(0, 0, false)
    assert(vd.getDimensions() == 16 and #px == 256)
    return "16x16"
  end)
  T("multidisplay", function()
    if multiNote:sub(1, 2) == "SKIP" then return "SKIP" end
    if multiNote:sub(1, 4) == "FAIL" then error(multiNote:sub(7)) end
    local w, h = screen.getDimensions()
    assert(w % #displays == 0)
    return multiNote .. " " .. w .. "x" .. h
  end)
end

-- -------------------------------------------------------------- display tests
local function display_tests()
  T("Display.dimensions", function()
    local w, h = screen.getDimensions()
    assert(w > 0 and h > 0)
    local sw, sh = screen.getSize()
    assert(type(sw) == "number" and type(sh) == "number")
    return w .. "x" .. h
  end)
  T("Display.calcTextSize", function()
    local w, h = screen.calcTextSize("Test", "Lexis")
    assert(w > 0 and h > 0)
    return w .. "x" .. h
  end)
  T("Display.threshold", function()
    local old = screen.getOptimizationThreshold()
    screen.setOptimizationThreshold(0.4)
    local now = screen.getOptimizationThreshold()
    screen.setOptimizationThreshold(old)
    return tostring(old) .. "->" .. tostring(now)
  end)
  T("Display.primitives", function()
    screen.clear("000000")
    screen.drawFilledRect(1, 1, 10, 10, "ff0000")
    screen.drawRect(12, 1, 10, 10, "00ff00")
    screen.drawLine(1, 13, 20, 13, "ffffff")
    screen.drawCircle(30, 30, 5, "00ffff")
    screen.drawFilledCircle(50, 30, 5, "ff00ff")
    screen.drawTriangle(1, 40, 10, 40, 5, 50, "ffff00")
    screen.drawFilledTriangle(15, 40, 25, 40, 20, 50, "ff8800")
    screen.drawWithPoints({ 40, 40, 50, 40, 45, 50 }, "ffffff")
    screen.drawFromTable({ { x = 60, y = 60, color = "ff0000" } })
    screen.drawText(1, 55, "OK", "ffffff", "Lexis", 100, false)
    screen.update()
    return "rect/circle/tri/points/table/text"
  end)
  T("Display.getPixel", function()
    screen.clear("000000")
    screen.drawPixel(3, 3, 0xFF00AA)
    screen.update()
    local p = screen.getPixel(3, 3)
    assert(p and math.floor(p.r * 255 + 0.5) == 255
      and math.floor(p.g * 255 + 0.5) == 0
      and math.floor(p.b * 255 + 0.5) == 170)
    return "255,0,170"
  end)
  T("Display.drawSprite", function()
    screen.clear("000000")
    local n = screen.drawSprite(2, 2, 2, 2,
      { "ff0000", "00ff00", "00ff00", "ff0000" }, "00ff00")
    screen.update()
    local a = screen.getPixel(2, 2)
    local b = screen.getPixel(3, 2)
    assert(n == 2 and math.floor(a.r * 255 + 0.5) == 255 and b.g == 0)
    return "2 px"
  end)
  T("font.register", function()
    sc.font.register("UltraTiny", {
      fontWidth = 1, fontHeight = 1,
      charset = { ["A"] = { "#" } }, errorChar = { "?" },
    })
    screen.clear("000000")
    screen.drawText(1, 1, "A", "ff0000", "UltraTiny", 16, false)
    screen.update()
    local p = screen.getPixel(1, 1)
    assert(math.floor(p.r * 255 + 0.5) == 255)
    return "1x1 glyph"
  end)
  T("Display.loadImage", function()
    screen.clear("000000")
    screen.loadImage(256, 256, "example.json")
    screen.update()
    return "example.json"
  end)
  T("Display.enableTouchScreen", function()
    screen.enableTouchScreen(true)
    return true
  end)
  T("Display.hide/show", function()
    screen.hide()
    screen.show()
    return true
  end)
  T("Display.getTouch*", function()
    local td = screen.getTouchData()
    local tt = screen.getTouchTable()
    assert(type(tt) == "table" or type(tt) == "userdata")
    return type(td) .. "/" .. type(tt)
  end)
end

-- ----------------------------------------------------------- component tests
local function comp_list(getter)
  if type(sc[getter]) ~= "function" then return {} end
  local ok, list = pcall(sc[getter])
  if ok and type(list) == "table" then return list end
  return {}
end

local function absent(label)
  add(label, "SKIP", "not connected")
end

local function component_tests()
  -- Keyboard
  local kbds = comp_list("getKeyboards")
  if #kbds == 0 then absent("Keyboard") else
    T("Keyboard", function()
      local k = kbds[1]
      local pressed = k.isPressed() == true
      local key = tostring(k.getLatestKeystroke())
      return "pressed=" .. tostring(pressed) .. " key=" .. key
    end)
  end

  -- Terminal
  local terms = comp_list("getTerminals")
  if #terms == 0 then absent("Terminal") else
    T("Terminal", function()
      local t = terms[1]
      t.send("SCX ultimate test: Terminal OK")
      local ri = t.receivedInputs()
      local inp = "<none>"
      if ri then inp = t.getInput() end
      return "sent, inputs=" .. tostring(ri) .. " last=" .. tostring(inp)
    end)
  end

  -- Hard drive (read-only test: load() must not destroy saved data)
  local drives = comp_list("getDrives")
  if #drives == 0 then absent("Harddrive") else
    T("Harddrive", function()
      local data = drives[1].load()
      assert(data == nil or type(data) == "table")
      return data and "has data" or "empty"
    end)
  end

  -- Hologram (create -> object handle -> setters/getters -> delete)
  local holos = comp_list("getHolograms")
  if #holos == 0 then absent("Hologram") else
    T("Hologram", function()
      local holo = holos[1]
      local pos = sm.vec3.new(0, 1, 0)
      local rot = sm.vec3.new(0, 45, 0)
      local scl = sm.vec3.one()
      local col = sm.color.new("ff0000")
      local cubeId = holo.createCube(pos, rot, scl, col)
      assert(type(cubeId) == "number")
      local sphereId = holo.createSphere(pos, sm.vec3.zero(), scl / 2, sm.color.new("00ff00"))
      local obj = holo.getObject(cubeId)
      assert(obj ~= nil)
      obj.setPosition(sm.vec3.new(0, 2, 0))
      obj.setRotation(sm.vec3.new(0, 90, 0))
      obj.setScale(sm.vec3.new(1, 2, 1))
      obj.setColor("00ff00")
      local p = obj.getPosition()
      assert(p and math.abs(p.y - 2) < 1e-6)
      assert(obj.isDeleted() == false)
      obj.delete()
      assert(obj.isDeleted() == true)
      assert(holo.getObject(cubeId) == nil)
      local sobj = holo.getObject(sphereId)
      assert(sobj ~= nil)
      sobj.delete()
      return "cube+sphere handle create/set/get/delete"
    end)
  end

  -- Light
  local lights = comp_list("getLights")
  if #lights == 0 then absent("Light") else
    T("Light", function()
      local l = lights[1]
      local c = l.getColor()
      l.setColor("ff8800")
      return "got color, set ff8800"
    end)
  end

  -- Speaker
  local spks = comp_list("getSpeakers")
  if #spks == 0 then absent("Speaker") else
    T("Speaker", function()
      local s = spks[1]
      s.playNote(100, 0, 5)
      s.beep()
      return "beep + playNote"
    end)
  end

  -- Camera (settings only; live video is tested by the camera example)
  local cams = comp_list("getCameras")
  if #cams == 0 then absent("Camera") else
    T("Camera.settings", function()
      local c = cams[1]
      c.setFov(90)
      c.setRange(32)
      c.setShadowRange(64)
      c.setOffsetX(0)
      c.setOffsetY(0)
      return "fov=90 range=32 shadow=64"
    end)
  end

  -- Radar
  local radars = comp_list("getRadars")
  if #radars == 0 then absent("Radar") else
    T("Radar", function()
      local r = radars[1]
      local targets = r.getTargets()
      r.setVerticalScanAngle(45)
      r.setHorizontalScanAngle(45)
      return "targets=" .. tostring(targets and #targets or 0) .. ", angles=45"
    end)
  end

  -- Radar warning receiver
  local rwrs = comp_list("getRadarWarningReceivers")
  if #rwrs == 0 then absent("RadarWarningReceiver") else
    T("RadarWarningReceiver", function()
      local t = rwrs[1].getTargets()
      return "targets=" .. tostring(t and #t or 0)
    end)
  end

  -- GPS
  local gpss = comp_list("getGPSs")
  if #gpss == 0 then absent("GPS") else
    T("GPS", function()
      local g = gpss[1].getGPSData()
      assert(type(g) == "table")
      return "data ok"
    end)
  end

  -- Motor (getters only; they require exactly 1 bearing / piston wired)
  local motors = comp_list("getMotors")
  if #motors == 0 then absent("Motor") else
    T("Motor.getters", function()
      local m = motors[1]
      local okA, a = pcall(m.getCurrentAngle)
      local okL, l = pcall(m.getCurrentLength)
      if not okA and not okL then
        error("needs 1 bearing or 1 piston connected")
      end
      return "angle=" .. (okA and tostring(a) or "-") .. " length=" .. (okL and tostring(l) or "-")
    end)
  end

  -- Laser
  local lasers = comp_list("getLasers")
  if #lasers == 0 then absent("Laser") else
    T("Laser", function()
      local l = lasers[1]
      local hit, data = l.getLaserData()
      local on = l.isBeamEnabled()
      l.toggleLaser(not on)
      l.toggleLaser(on)
      return "hit=" .. tostring(hit) .. " beam=" .. tostring(on)
    end)
  end

  -- Seat controller (getters)
  local seats = comp_list("getSeatControllers")
  if #seats == 0 then absent("SeatController") else
    T("SeatController", function()
      local s = seats[1]
      s.getSeatData()
      s.getJointData()
      s.getCameraData()
      s.getSteeringAngles()
      return "getters ok"
    end)
  end

  -- Gravity controller
  local gravs = comp_list("getGravityControllers")
  if #gravs == 0 then absent("GravityController") else
    T("GravityController", function()
      local g = gravs[1]
      local mult = g.getMultiplier()
      local bm = g.getBodyMass()
      local cm = g.getCreationMass()
      return "mult=" .. tostring(mult) .. " bodyMass=" .. tostring(bm ~= nil and "ok" or "-") .. " creation=" .. tostring(cm ~= nil and "ok" or "-")
    end)
  end

  -- Collision detector
  local cols = comp_list("getCollisionDetectors")
  if #cols == 0 then absent("CollisionDetector") else
    T("CollisionDetector", function()
      local c = cols[1]
      local col = c.isColliding()
      local mel = c.isMeleeing()
      c.getLastCollisionEvent()
      c.getLastMeleeEvent()
      return "colliding=" .. tostring(col) .. " melee=" .. tostring(mel)
    end)
  end

  -- Network port
  local ports = comp_list("getNetworkPorts")
  if #ports == 0 then absent("NetworkPort") else
    T("NetworkPort", function()
      local p = ports[1]
      local n = p.getTotalPackets()
      local hc = p.hasConnection()
      return "packets=" .. tostring(n) .. " connected=" .. tostring(hc)
    end)
  end

  -- Antenna: an Antenna is networkingIO-wired to a NetworkPort (it is NOT a
  -- direct computer child, so sc.getComponents("Antennas") is always empty);
  -- reach it through NetworkPort.getAntenna(), which returns the object table.
  T("Antenna", function()
    local ports = comp_list("getNetworkPorts")
    local ant = nil
    for i = 1, #ports do
      local ok, a = pcall(ports[i].getAntenna)
      if ok and a ~= nil then ant = a break end
    end
    if ant == nil then
      if #ports == 0 then return "SKIP" end
      error("no antenna connected to the network port")
    end
    local name = ant.getName()
    local hc = ant.hasConnection()
    return "name=" .. tostring(name) .. " connected=" .. tostring(hc)
  end)

  -- Power components (battery / breaker / generator / solar panel)
  local pwrs = comp_list("getPowerSources")
  if #pwrs == 0 then absent("PowerComponent") else
    T("PowerComponents", function()
      local ok_names = {}
      local methods = {}
      local n = math.min(#pwrs, 4)
      for i = 1, n do
        local p = pwrs[i]
        local ok, nm = pcall(p.getName)
        if ok then ok_names[#ok_names + 1] = tostring(nm) end
        for _, m in ipairs({ "getPower", "getUsedPower", "getStats", "getCharge",
          "getChargeDelta", "isActive", "getPowerTransfer", "getEfficiency" }) do
          local fn = p[m]
          local mok = pcall(fn)
          if mok and not methods[m] then methods[m] = true end
        end
      end
      local ms = {}
      for k in pairs(methods) do ms[#ms + 1] = k end
      table.sort(ms)
      return "n=" .. #pwrs .. " [" .. table.concat(ok_names, ",") .. "] " .. table.concat(ms, ",")
    end)
  end

  -- Registers (sc.getReg needs a register named "test"; OutputRegister command test)
  T("InputRegister", function()
    local ok, list = pcall(sc.getComponents, "InputRegisters")
    local regs = (ok and type(list) == "table") and list or {}
    if #regs == 0 then return "SKIP" end
    local okGet, v = pcall(sc.getReg, "test")
    if okGet then
      return #regs .. " reg, getReg('test')=" .. tostring(v)
    end
    return #regs .. " reg (no register named 'test')"
  end)
  T("OutputRegister", function()
    local ok, list = pcall(sc.getComponents, "OutputRegisters")
    if not ok or type(list) ~= "table" or #list == 0 then return "SKIP" end
    sc.setReg("test", 1)
    sc.setReg("test", 0)
    return #list .. " reg, setReg('test') sent"
  end)
end

-- ---------------------------------------------------------------- UI / paging
local tick = 0
local pageIdx = 1
local tickInPage = 0
local keyboard = comp_list("getKeyboards")[1]
local terminal = comp_list("getTerminals")[1]
local lastTouch = nil
local lastKey = nil
local touchPrev = {}
local keyPrev = nil
local pages = 1
local needsRedraw = true

local function render()
  local w, h = screen.getDimensions()
  local lh = 9
  local top = 22
  local footH = 16
  local maxLines = math.max(1, math.floor((h - top - footH - 2) / lh))
  pages = math.max(1, math.ceil(#results / maxLines))
  pageIdx = ((pageIdx - 1) % pages) + 1
  local first = (pageIdx - 1) * maxLines + 1
  screen.clear("0b1020")
  screen.drawFilledRect(1, 1, w, 18, "1b2a4a")
  screen.drawText(4, 5, "SCX TEST OK " .. nok .. " FAIL " .. nfail .. " SKIP " .. nskip,
    "ffffff", "Lexis", w - 8, false)
  local y = top
  for i = first, math.min(#results, first + maxLines - 1) do
    local r = results[i]
    local col = "c9b458"
    if r.status == "OK" then col = "7dff9b"
    elseif r.status == "FAIL" then col = "ff6b6b" end
    local line = r.name .. (r.detail ~= "" and (" - " .. r.detail) or "")
    local maxChars = math.max(4, math.floor((w - 8) / 6))
    if #line > maxChars then line = line:sub(1, math.max(1, maxChars - 2)) .. ".." end
    screen.drawText(4, y, line, col, "Lexis", w - 8, false)
    y = y + lh
  end
  screen.drawFilledRect(1, h - footH, w, footH, "101828")
  local foot = "p" .. pageIdx .. "/" .. pages .. " t" .. tick
  if lastTouch then foot = foot .. " " .. lastTouch end
  if lastKey then foot = foot .. " key " .. lastKey end
  screen.drawText(4, h - 13, foot, "9fb7d9", "Lexis", w - 8, false)
  screen.update()
end

local function run_all()
  module_tests()
  display_tests()
  component_tests()
  -- one line summary in the editor console
  print("SCX ULTIMATE TEST: OK=" .. nok .. " FAIL=" .. nfail .. " SKIP=" .. nskip)
  for i = 1, #results do
    local r = results[i]
    if r.status == "FAIL" then
      print("FAIL " .. r.name .. ": " .. r.detail)
    end
  end
  if terminal then
    terminal.send("SCX TEST: OK=" .. nok .. " FAIL=" .. nfail .. " SKIP=" .. nskip)
    local sent = 0
    for i = 1, #results do
      local r = results[i]
      if r.status == "FAIL" and sent < 10 then
        terminal.send("FAIL " .. r.name .. ": " .. r.detail)
        sent = sent + 1
      end
    end
  end
end

function onLoad()
  run_all()
  needsRedraw = true
end

function onUpdate()
  tick = tick + 1
  tickInPage = tickInPage + 1

  -- live input footer + page advance on new key/touch press
  if keyboard then
    local okP, pressed = pcall(keyboard.isPressed)
    if okP and pressed == true then
      local okK, key = pcall(keyboard.getLatestKeystroke)
      if okK and key and key ~= "" then
        if key ~= keyPrev then
          keyPrev = key
          lastKey = tostring(key)
          pageIdx = pageIdx + 1
          tickInPage = 0
          needsRedraw = true
        end
      end
    else
      keyPrev = nil
    end
  end
  for i = 1, #displays do
    local okT, t = pcall(displays[i].getTouchData)
    if okT and t and type(t) == "table" then
      local key = tostring(t.x) .. "," .. tostring(t.y) .. "," .. tostring(t.state)
      if touchPrev[i] ~= key then
        touchPrev[i] = key
        lastTouch = "d" .. i .. " " .. key
        if t.state == 1 then
          pageIdx = pageIdx + 1
          tickInPage = 0
        end
        needsRedraw = true
      end
    end
  end

  if tickInPage >= 90 then
    tickInPage = 0
    pageIdx = pageIdx + 1
    needsRedraw = true
  end
  if needsRedraw then
    needsRedraw = false
    local ok, err = pcall(render)
    if not ok then
      pcall(print, "SCX TEST render error: " .. tostring(err))
    end
  end
end
