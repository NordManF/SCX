-- ============================================================================
-- SCX Player library — reusable media player on top of sc.player.
-- Independent of YouTube / HTTP libraries: plays ANY source that the host
-- media engine supports (YouTube id/url, direct https video URL, local file).
--
-- Host media engine: yt-dlp + ffmpeg (auto-downloaded once by scx-host),
-- video is written to the Display at its native resolution (30 fps, letterbox),
-- audio is approximated through the Speaker component.
--
-- Module API (returned table):
--   Player.play(source[, opts])   opts = { display=, speaker=,
--       audio="speaker"|"pc"|"net"|"both"|"none", audioDelay=seconds, onEnd=fn(status) }
--       audio="net": real sound on this PC + streamed to all clients in MP
--       (Steam P2P), fading with distance from the display.
--   Player.stop()
--   Player.status()               host status string
--   Player.isPlaying()            status == "playing"
--   Player.isBusy()               loading/buffering/playing
--   Player.poll()                 call from onUpdate; fires opts.onEnd once
--   Player.checkTouchStop(display) tap on display stops playback
--   Player.drawLoading(display, title, status)
-- ============================================================================

local Player = {}

local state = {
  active = false,
  last_status = nil,
  on_end = nil,
  display = nil,
  last_touch_down = false,
}

local function is_terminal(st)
  if type(st) ~= "string" then return true end
  return st == "ended" or st == "stopped" or st == "idle" or st == "unavailable"
    or st:sub(1, 6) == "error:"
end

local function is_touch_down(display)
  if not display or not display.getTouchData then return false end
  local ok, t = pcall(display.getTouchData)
  return ok and type(t) == "table" and t.state == 1
end

function Player.play(source, opts)
  if type(source) ~= "string" or source == "" then
    return nil, "source must be a non-empty string (url, path or video id)"
  end
  opts = opts or {}
  local display = opts.display or sc.getDisplays()[1]
  if not display then return nil, "no display connected" end
  local speaker = opts.speaker
  if speaker == nil then speaker = sc.getSpeakers()[1] end
  if not sc.player then return nil, "sc.player is not available (update scx-host)" end
  local call_ok, ok, err = pcall(sc.player.play, source, {
    display = display, speaker = speaker, audio = opts.audio, audioDelay = opts.audioDelay,
  })
  if not call_ok then return nil, tostring(ok) end
  if not ok then return nil, err end
  state.display = display
  state.on_end = opts.onEnd or opts.on_end
  state.active = true
  state.last_status = "starting"
  pcall(display.enableTouchScreen, true)
  state.last_touch_down = is_touch_down(display)
  return true
end

function Player.stop()
  state.active = false
  state.last_status = "stopped"
  if sc.player then sc.player.stop() end
end

function Player.status()
  if sc.player then return sc.player.status() end
  return "unavailable"
end

function Player.isPlaying()
  return Player.status() == "playing"
end

function Player.isBusy()
  return not is_terminal(Player.status())
end

-- Call once per onUpdate. Returns the terminal status when playback ends
-- (and invokes opts.onEnd(status) once).
function Player.poll()
  if not state.active then return nil end
  local st = Player.status()
  if st ~= state.last_status then
    state.last_status = st
    if is_terminal(st) then
      state.active = false
      if state.on_end then pcall(state.on_end, st) end
      return st
    end
  end
  return nil
end

-- Simple loading screen while the host resolves/buffers the stream.
function Player.drawLoading(display, title, status)
  if not display then return end
  local w, h = display.getDimensions()
  display.clear("0f0f0f")
  display.drawFilledRect(1, 1, w, 24, "cc0000")
  display.drawText(6, 6, title or "Player", "ffffff", "Lexis", 160, false)
  display.drawText(6, 44, "Loading: " .. tostring(status or ""), "ffff66", "Lexis", w - 12, true)
  display.drawText(4, h - 12, "tap / q to cancel", "9fb7d9", "Lexis", w - 8, false)
  display.update()
end

-- Returns true when a new touch press edge was seen (and stops the player).
function Player.checkTouchStop(display)
  local down = is_touch_down(display)
  local triggered = down and not state.last_touch_down
  state.last_touch_down = down
  if triggered then
    Player.stop()
    return true
  end
  return false
end

return Player
