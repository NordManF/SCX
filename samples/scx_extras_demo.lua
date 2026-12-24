-- ============================================================================
-- SCX EXTRAS DEMO
-- Paste into a Computer's /Main.lua (with a Display connected).
-- Demonstrates the SCX host extras:
--   * coroutine (LuaJIT coroutines in the sandbox)
--   * sc.perf (host memory / CPU metrics)
--   * sc.fs (multi-file filesystem on the Hard Drive)
--   * sc.net (world-local LAN bus between computers)
--   * sc.http.get (async HTTP(S) GET with a callback)
--   * sc.font.register + display.drawSprite (custom font + sprite blit)
-- ============================================================================

local display = sc.getDisplays()[1]
assert(display, "Connect a Display")
local W, H = display.getDimensions()
local terminal = sc.getTerminals()[1]
local tick = 0
local log = {}

local function note(s)
  log[#log + 1] = s
  if #log > 8 then table.remove(log, 1) end
  if terminal then pcall(terminal.send, s) end
end

-- 1) coroutine: a tiny generator used to produce the animated marquee
local marquee = coroutine.wrap(function()
  local text = "SCX EXTRAS: coroutine / perf / fs / net / http / font+sprite   "
  local i = 1
  while true do
    coroutine.yield(text:sub(i, i) .. text:sub(i + 1) .. text:sub(i + 2) .. text:sub(i + 3))
    i = i + 1
    if i > #text then i = 1 end
  end
end)

-- 2) custom 4x5 font: glyph "S" only (errorChar is also "S"), width 4 height 5
sc.font.register("Demo4x5", {
  fontWidth = 4,
  fontHeight = 5,
  charset = {
    ["S"] = {
      ".###",
      "#...",
      ".###",
      "...#",
      "###.",
    },
  },
  errorChar = {
    ".###",
    "#...",
    ".###",
    "...#",
    "###.",
  },
})

-- 3) sprite: 8x8 checker with a transparent color
local sprite = {}
for y = 0, 7 do
  for x = 0, 7 do
    local c
    if x == 0 or y == 0 or x == 7 or y == 7 then
      c = "ffffff"
    elseif ((x + y) % 2) == 0 then
      c = "e95420"
    else
      c = "77216f"
    end
    sprite[#sprite + 1] = c
  end
end

-- 4) http state (filled by the async callback)
local httpState = "GET pending..."
local httpDone = false

local function http_fetch(url)
  httpDone = false
  httpState = "GET " .. url
  sc.http.get(url, function(ok, status, body)
    httpDone = true
    if ok then
      local flat = tostring(body):gsub("%s+", " ")
      if #flat > 40 then flat = flat:sub(1, 40) .. ".." end
      httpState = "HTTP " .. status .. ": " .. flat
    else
      httpState = "HTTP error: " .. tostring(body)
    end
    note("http done: " .. httpState)
  end, 10000)
end

-- 5) fs state
local fsState = "fs: not tested"
local function test_fs()
  if not sc.fs.available() then
    fsState = "fs: no hard drive"
    return
  end
  sc.fs.write("/scx_demo/notes.txt", "hello\n")
  sc.fs.append("/scx_demo/notes.txt", "world")
  local txt = sc.fs.read("/scx_demo/notes.txt")
  local files = sc.fs.list("/scx_demo") or {}
  local names = {}
  for i = 1, #files do names[i] = files[i].name end
  sc.fs.remove("/scx_demo/notes.txt")
  sc.fs.remove("/scx_demo")
  fsState = "fs: " .. tostring(txt):gsub("\n", "|") .. " [" .. table.concat(names, ",") .. "]"
end

-- 6) network state (run the same script on a second computer in the world)
local netState = "net: none"
local function poll_net()
  local msgs = sc.net.recv("scx_demo_lan")
  if msgs then
    for i = 1, #msgs do
      local m = msgs[i]
      netState = "net <- #" .. tostring(m.from) .. ": " .. tostring(type(m.data) == "table" and m.data.text or m.data)
      note("net rx from " .. tostring(m.from) .. ": " .. tostring(type(m.data) == "table" and m.data.text or m.data))
    end
  end
end

local function draw()
  local mem = sc.perf.mem_kb()
  local peak = sc.perf.peak_kb()
  local cpu = sc.perf.cpu_ms()
  display.clear("0b1020")
  display.drawFilledRect(1, 1, W, 16, "1b2a4a")
  display.drawText(4, 4, "SCX EXTRAS DEMO", "ffffff", "Lexis", W - 8, false)

  local y = 22
  display.drawText(4, y, "coro: " .. marquee(), "7dff9b", "Lexis", W - 8, false); y = y + 10
  display.drawText(4, y, string.format("perf: mem %.1f KB peak %.1f KB cpu %.0f ms",
    mem, peak, cpu), "7dff9b", "Lexis", W - 8, false); y = y + 10
  display.drawText(4, y, fsState, "c9b458", "Lexis", W - 8, false); y = y + 10
  display.drawText(4, y, netState, "8fb7ff", "Lexis", W - 8, false); y = y + 10
  display.drawText(4, y, httpState, httpDone and "7dff9b" or "c9b458", "Lexis", W - 8, false); y = y + 16

  -- custom font + sprite visuals
  display.drawText(4, y, "SSSSS", "ffffff", "Demo4x5", 40, false)
  display.drawSprite(40, y - 2, 8, 8, sprite, nil)
  y = y + 24

  -- status footer with log lines
  for i = 1, #log do
    if y > H - 12 then break end
    display.drawText(4, y, log[i], "9fb7d9", "Lexis", W - 8, false)
    y = y + 9
  end
  display.drawText(4, H - 10, "tick " .. tick, "55607a", "Lexis", W - 8, false)
  display.update()
end

function onLoad()
  -- coroutine sanity check
  local co = coroutine.wrap(function(a)
    local b = coroutine.yield(a + 1)
    return b * 2
  end)
  assert(co(10) == 11 and co(21) == 42, "coroutine broken")
  note("coroutine OK")
  test_fs()
  note(fsState)
  http_fetch("https://api.github.com/zen")
  sc.net.send("scx_demo_lan", { text = "hello from #" .. tostring(tick) })
  draw()
end

function onUpdate()
  tick = tick + 1
  poll_net()
  if tick % 60 == 1 then
    sc.net.send("scx_demo_lan", { text = "ping tick " .. tick })
  end
  if tick % 30 == 1 then
    if not httpDone and tick % 300 == 1 then
      http_fetch("https://api.github.com/zen")
    end
    draw()
  elseif tick % 5 == 0 then
    draw() -- marquee animation
  end
end
