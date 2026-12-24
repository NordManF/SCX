-- ============================================================================
-- SCX multiplayer audio test (ScrapComputers computer script).
--
-- Plays a short YouTube video with REAL audio:
--   audio = "net"  -> sound on the world host's PC AND on every player's own
--                     PC in multiplayer (Steam P2P); volume fades with
--                     distance from the display: 1.0 under 3 m -> 0 past 32 m.
--   audio = "pc"   -> real sound on the host PC only (same distance fade).
--   audio = "speaker" -> old synthesized notes through the in-game Speaker.
--
-- Keys on a connected Keyboard:
--   r  restart            s  stop
--   [  delay -0.1 s       ]  delay +0.1 s      a  auto delay
--   n  mode "net"         p  mode "pc"         k  mode "speaker"
--
-- In single-player walk away from the display: the sound gets quieter.
-- In multiplayer both players must have the same SCX package; host starts the
-- video, clients hear it on their own PCs after a moment.
-- ============================================================================

local VIDEO = "jNQXAC9IVRw" -- "Me at the zoo" (19 s)
local mode = "net"
local delaySec = -1 -- -1 = automatic delay
local delayText = "auto"

local disp, kb
local tick = 0
local started = false
local lastStatus = ""
local keyPrev = nil

local function log(s)
  sc.console.log("[mp-audio] %s", tostring(s))
end

local function draw()
  if not disp then return end
  local w, h = disp.getDimensions()
  disp.clear("0b1220")
  disp.drawFilledRect(1, 1, w, 20, "1b2a4a")
  disp.drawText(4, 6, "SCX MP AUDIO TEST", "ffffff", "Lexis", w - 8, false)
  disp.drawText(4, 26, "mode: " .. mode .. "   delay: " .. delayText, "9fe0ff", "Lexis", w - 8, false)
  disp.drawText(4, 38, "status: " .. tostring(lastStatus), "ffff66", "Lexis", w - 8, true)
  disp.drawText(4, 52, "video: " .. VIDEO, "9fb7d9", "Lexis", w - 8, false)
  disp.drawText(4, 64, "r restart  s stop  [ ] delay  a auto  n/p/k mode", "7f93b0", "Lexis", w - 8, true)
  disp.drawText(4, 82, "walk away from the screen: quieter (3 m .. 32 m)", "7f93b0", "Lexis", w - 8, true)
  disp.update()
end

local function play()
  if delaySec >= 0 then
    delayText = string.format("%.1f s", delaySec)
  else
    delayText = "auto"
  end
  local opts = { display = disp, audio = mode }
  if delaySec >= 0 then opts.audioDelay = delaySec end
  local ok, err = sc.player.play(VIDEO, opts)
  log("play mode=" .. mode .. " delay=" .. delayText .. " -> " .. tostring(ok) .. " " .. tostring(err))
  lastStatus = ok and "starting" or ("error: " .. tostring(err))
  draw()
end

function onLoad()
  disp = sc.getDisplays()[1]
  kb = sc.getKeyboards()[1]
  draw()
end

function onUpdate()
  tick = tick + 1
  if not started and disp then
    started = true
    play()
  end
  if kb then
    local okP, pressed = pcall(kb.isPressed)
    local key = nil
    if okP and pressed == true then
      local okK, k = pcall(kb.getLatestKeystroke)
      if okK and k and k ~= "" then key = tostring(k) end
    end
    if key ~= keyPrev then
      keyPrev = key
      if key == "r" then
        play()
      elseif key == "s" then
        sc.player.stop()
        lastStatus = "stopped"
        log("stop")
        draw()
      elseif key == "[" or key == "]" then
        local step = (key == "]") and 0.1 or -0.1
        if delaySec < 0 then delaySec = 0.2 end
        delaySec = delaySec + step
        if delaySec < 0 then delaySec = 0 end
        delayText = string.format("%.1f s", delaySec)
        local ok, err = sc.player.setAudioDelay(delaySec)
        log("delay " .. delayText .. " -> " .. tostring(ok) .. " " .. tostring(err))
        draw()
      elseif key == "a" then
        delaySec = -1
        delayText = "auto"
        sc.player.setAudioDelay(-1)
        log("delay auto")
        draw()
      elseif key == "n" or key == "p" or key == "k" then
        if key == "n" then
          mode = "net"
        elseif key == "p" then
          mode = "pc"
        else
          mode = "speaker"
        end
        play()
      end
    end
  end
  if tick % 10 == 0 then
    local st = sc.player.status()
    if st ~= lastStatus then
      lastStatus = st
      log("status: " .. st)
      draw()
    end
  end
end
