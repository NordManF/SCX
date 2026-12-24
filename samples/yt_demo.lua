-- ============================================================================
-- SCX YouTube library (for SC-OS Browser / any script)
--
-- Depends on SCX host extras (already in scx-host):
--   sc.http.get(url, cb[, timeout])   async HTTP(S) GET (binary-safe body)
--   sc.openUrl(url)                   open URL in the PC default browser
--   display.drawJpeg(x,y,w,h,bytes)   draw a JPEG from raw bytes
--
-- Usage:
--   local yt = require("/yt.lua")      -- or inline into SC-OS build
--   yt.search("scrap mechanic", function(ok, items, err) ... end)
--   yt.fetchThumbnail(item.id, function(ok, jpegBytes) ... end)
--   yt.oembed(item.id, function(ok, info) ... end)
--   yt.play(item.id)                   -- opens YouTube in the browser
--
-- Playback note: the game display cannot decode YouTube's DASH video/audio
-- streams, so yt.play() opens the watch page in the system default browser on
-- the PC that runs the world host (sc.openUrl). Inside the browser app you can
-- render search results, thumbnails and metadata on the display.
-- ============================================================================

local YT = {}

local function json_unescape(s)
  if not s then return nil end
  return (s:gsub('\\(["\\/bfnrtu])', function(c)
    if c == '"' then return '"'
    elseif c == '\\' then return '\\'
    elseif c == '/' then return '/'
    elseif c == 'b' then return '\b'
    elseif c == 'f' then return '\f'
    elseif c == 'n' then return '\n'
    elseif c == 'r' then return '\r'
    elseif c == 't' then return '\t'
    end
    return '\\u'
  end):gsub("\\u0026", "&"):gsub("\\u003c", "<"):gsub("\\u003e", ">"):gsub("\\u0027", "'"))
end

local function match_json_string(chunk, prefix_pat)
  local _, e = chunk:find(prefix_pat)
  if not e then return nil end
  local i = e + 1
  local len = #chunk
  while i <= len do
    local ch = chunk:sub(i, i)
    if ch == '\\' then
      i = i + 2
    elseif ch == '"' then
      return chunk:sub(e + 1, i - 1)
    else
      i = i + 1
    end
  end
  return nil
end

local function url_encode(s)
  return (tostring(s):gsub("[^%w%-_%.~]", function(c)
    return string.format("%%%02X", string.byte(c))
  end))
end

YT.url_encode = url_encode

function YT.searchUrl(query)
  return "https://www.youtube.com/results?search_query=" .. url_encode(query or "")
end

-- Parses the HTML of youtube.com/results (ytInitialData) into a list of videos:
--   { id, title, channel, length, views, published, thumb, url }
function YT.parseSearch(html)
  local out = {}
  if type(html) ~= "string" then return out end
  local needle = '"videoRenderer":{'
  local pos = 1
  local seen = {}
  while #out < 60 do
    local s = string.find(html, needle, pos, true)
    if not s then break end
    local chunk = string.sub(html, s, math.min(#html, s + 3500))
    local id = chunk:match('"videoId":"([%w_-]+)"')
    if id and not seen[id] then
      local title = match_json_string(chunk, '"title":{"runs":%[{"text":"')
        or match_json_string(chunk, '"title":{"simpleText":"')
      if title then
        seen[id] = true
        local channel = match_json_string(chunk, '"longBylineText":{"runs":%[{"text":"')
          or match_json_string(chunk, '"ownerText":{"runs":%[{"text":"')
          or match_json_string(chunk, '"shortBylineText":{"runs":%[{"text":"')
        local length = match_json_string(chunk, '"lengthText":.-"simpleText":"')
        local published = match_json_string(chunk, '"publishedTimeText":{"simpleText":"')
        local views = match_json_string(chunk, '"viewCountText":{"simpleText":"')
        out[#out + 1] = {
          id = id,
          title = json_unescape(title),
          channel = json_unescape(channel),
          length = length,
          views = views,
          published = published,
          thumb = YT.thumbnailUrl(id),
          url = "https://www.youtube.com/watch?v=" .. id,
        }
      end
    end
    pos = s + #needle
  end
  return out
end

function YT.thumbnailUrl(id, quality)
  quality = quality or "mqdefault"
  return "https://i.ytimg.com/vi/" .. tostring(id) .. "/" .. quality .. ".jpg"
end

-- Asynchronous search: callback(ok, items, err, status, bytes)
function YT.search(query, callback)
  return sc.http.get(YT.searchUrl(query), function(ok, status, body)
    if not ok then
      callback(false, nil, tostring(body))
      return
    end
    local items = YT.parseSearch(body)
    callback(true, items, nil, status, #body)
  end, 20000)
end

-- /feed/trending returns an empty JS-only shell to plain HTTP clients;
-- searching "trending now" gives a usable list instead.
function YT.trending(callback)
  return YT.search("trending now", callback)
end

-- Fetches the JPEG thumbnail bytes: callback(ok, jpegBytes, status)
function YT.fetchThumbnail(id, callback, quality)
  return sc.http.get(YT.thumbnailUrl(id, quality), function(ok, status, body)
    if ok and type(body) == "string" and #body > 0 then
      callback(true, body, status)
    else
      callback(false, nil, tostring(body))
    end
  end, 15000)
end

-- oEmbed metadata: callback(ok, info, err, status)
-- info = { title, author_name, thumbnail_url, width, height, ... }
function YT.oembed(id, callback)
  local url = "https://www.youtube.com/oembed?format=json&url=" ..
    url_encode("https://www.youtube.com/watch?v=" .. tostring(id))
  return sc.http.get(url, function(ok, status, body)
    if not ok then
      callback(false, nil, tostring(body))
      return
    end
    local okj, t = pcall(sc.json.toTable, body)
    if not okj or type(t) ~= "table" then
      callback(false, nil, "bad oembed json")
      return
    end
    callback(true, t, nil, status)
  end, 15000)
end

function YT.extractId(url)
  if type(url) ~= "string" then return nil end
  return url:match("[?&]v=([%w_-]+)")
    or url:match("youtu%.be/([%w_-]+)")
    or url:match("/shorts/([%w_-]+)")
    or url:match("/embed/([%w_-]+)")
end

function YT.watchUrl(id)
  return "https://www.youtube.com/watch?v=" .. tostring(id)
end

-- Opens the watch page in the system default browser on the PC where the
-- world host runs (sc.openUrl). Actual video playback happens in that browser:
-- the game display cannot decode YouTube video streams.
function YT.play(idOrUrl)
  local id = YT.extractId(idOrUrl) or idOrUrl
  if type(id) ~= "string" or id == "" then return nil, "bad video id" end
  if not sc.openUrl then return nil, "sc.openUrl is not available" end
  return sc.openUrl(YT.watchUrl(id))
end

-- Plays the video INSIDE the game display via the built-in SCX media
-- player (sc.player): video is decoded by ffmpeg on the host and written to
-- the display at its native resolution (30 fps); audio is approximated as
-- notes through the Speaker component. opts = { display = ..., speaker = ... }.
function YT.watch(idOrUrl, opts)
  local id = YT.extractId(idOrUrl) or idOrUrl
  if type(id) ~= "string" or id == "" then return nil, "bad video id" end
  if not sc.player then return nil, "sc.player is not available (update scx-host)" end
  return sc.player.play(YT.watchUrl(id), opts)
end

-- Optional helper: draw a video card (thumbnail via drawJpeg + title/meta).
-- thumbBytes is the binary JPEG from YT.fetchThumbnail.
function YT.drawCard(display, x, y, w, h, item, thumbBytes, fontName, selected)
  local bg = selected and "303a55" or "151b2b"
  display.drawFilledRect(x, y, w, h, bg)
  if selected then display.drawRect(x, y, w, h, "e95420") end
  local tw = 0
  if thumbBytes and #thumbBytes > 0 then
    local iw = h - 6
    local ih = math.floor(iw * 9 / 16)
    if ih > h - 6 then ih = h - 6; iw = math.floor(ih * 16 / 9) end
    if iw > 0 and ih > 0 then
      pcall(display.drawJpeg, x + 3, y + 3, iw, ih, thumbBytes)
      tw = iw + 6
    end
  end
  display.drawText(x + 3 + tw, y + 3, item.title or "?", "ffffff",
    fontName or "Lexis", w - tw - 8, true)
  local meta = (item.channel or "") .. (item.length and ("  " .. item.length) or "")
  display.drawText(x + 3 + tw, y + h - 23, tostring(item.views or ""), "c9b458",
    fontName or "Lexis", w - tw - 8, false)
  display.drawText(x + 3 + tw, y + h - 12, meta, "9fb7d9",
    fontName or "Lexis", w - tw - 8, false)
end
local yt = YT

-- ============================================================================
-- SCX YOUTUBE BROWSER DEMO (uses the yt.lua library below, embedded)
-- Display required, Keyboard optional: 1-4 search presets, w/s select,
-- e/Enter play INSIDE display (sc.player), b open in browser, r reload,
-- m cycle audio mode (net -> pc -> speaker -> both -> none; default "net" =
-- real sound on the host PC and on every player's PC in multiplayer via
-- Steam P2P, fading with distance from the display).
-- While playing: q stops, [ / ] shift client audio delay by -/+ 0.1 s
-- (A/V sync), a back to automatic delay.
-- ============================================================================
local display = sc.getDisplays()[1]
assert(display, "Connect a Display")
local W, H = display.getDimensions()
local keyboard = sc.getKeyboards()[1]
local terminal = sc.getTerminals()[1]

local QUERIES = { "scrap mechanic", "youtube", "trailmakers", "music" }
local FONT = "Lexis"
local CARD_H = 52
local LIST_TOP = 42
local LIST_BOTTOM = H - 16
local VISIBLE = math.max(1, math.floor((LIST_BOTTOM - LIST_TOP) / CARD_H))

local query = QUERIES[1]
local items = {}
local selected = 1
local scroll = 1
local loading = false
local status = ""
local thumbs = {}
local pendingThumb = {}
local tick = 0
local lastKey = nil
local toast = nil
local playing = false
local lastTouchKey = nil
local searchGen = 0
local searchHttpId = nil

local function log(msg)
  if terminal then pcall(terminal.send, msg) end
  if sc.console and sc.console.log then pcall(sc.console.log, "[yt] %s", tostring(msg)) end
end

-- audio test controls (real MP audio: audio="net" + distance fade)
local AUDIO_MODES = { "net", "pc", "speaker", "both", "none" }
local audioMode = "net"
local audioDelay = -1 -- seconds; -1 = automatic (A/V sync)
local playKeyPrev = nil

local function delayLabel()
  if audioDelay >= 0 then return string.format("%.1f s", audioDelay) end
  return "auto"
end

local function setDelay(sec)
  audioDelay = sec
  if audioDelay < 0 then audioDelay = -1 end
  local ok, err = sc.player.setAudioDelay((audioDelay >= 0) and audioDelay or -1)
  log("audio delay " .. delayLabel() .. " -> " .. tostring(ok) .. " " .. tostring(err))
end

local function cycleAudioMode()
  local idx = 1
  for i, m in ipairs(AUDIO_MODES) do
    if m == audioMode then idx = i end
  end
  audioMode = AUDIO_MODES[(idx % #AUDIO_MODES) + 1]
  toast = "Audio: " .. audioMode .. "  delay: " .. delayLabel()
  log("audio mode -> " .. audioMode)
end

local function ensureThumbs()
  local last = math.min(#items, scroll + VISIBLE)
  for i = scroll, last do
    local it = items[i]
    if it and not thumbs[it.id] and not pendingThumb[it.id] then
      pendingThumb[it.id] = true
      yt.fetchThumbnail(it.id, function(ok, bytes)
        pendingThumb[it.id] = nil
        if ok then
          thumbs[it.id] = bytes
          redraw()
        end
      end)
    end
  end
end

function redraw()
  if playing then return end
  display.clear("0f0f0f")
  display.drawFilledRect(1, 1, W, 24, "cc0000")
  display.drawText(6, 6, "YouTube", "ffffff", FONT, 60, false)
  display.drawText(64, 8, query, "ffd6d6", FONT, W - 70, false)
  if loading then
    display.drawText(4, 28, "Searching...", "ffff66", FONT, W - 8, false)
  else
    display.drawText(4, 28, status, "9fb7d9", FONT, W - 8, false)
  end
  ensureThumbs()
  local y = LIST_TOP
  if #items == 0 and not loading then
    display.drawText(8, LIST_TOP + 8, "No results", "ffffff", FONT, W - 16, false)
  end
  local last = math.min(#items, scroll + VISIBLE - 1)
  for i = scroll, last do
    local it = items[i]
    if it then
      yt.drawCard(display, 2, y, W - 4, CARD_H - 2, it, thumbs[it.id], FONT, i == selected)
      y = y + CARD_H
    end
  end
  display.drawFilledRect(1, H - 14, W, 14, "202020")
  local foot = toast or ("1-4 search w/s sel e play b browser r reload m audio:" .. audioMode
    .. " delay:" .. delayLabel())
  display.drawText(4, H - 11, foot, "b0b0b0", FONT, W - 8, false)
  display.update()
end

local function run_search(q)
  if searchHttpId and sc.http and sc.http.cancel then
    pcall(sc.http.cancel, searchHttpId)
    searchHttpId = nil
  end
  searchGen = searchGen + 1
  local gen = searchGen
  query = q or query
  loading = true
  status = "GET " .. yt.searchUrl(query)
  items = {}
  selected = 1
  scroll = 1
  redraw()
  searchHttpId = yt.search(query, function(ok, list, err, code, bytes)
    if gen ~= searchGen then return end
    searchHttpId = nil
    loading = false
    if ok then
      items = list or {}
      selected = 1
      scroll = 1
      status = #items .. " videos (" .. tostring(bytes) .. " bytes)"
      log("YT search '" .. query .. "': " .. #items .. " results")
    else
      status = "Error: " .. tostring(err)
      log("YT error: " .. tostring(err))
    end
    redraw()
  end)
end

local function play(i)
  local it = items[i]
  if not it then return end
  -- audio = "net" (default): real audio on this PC (fades with distance from
  -- the display) and streamed to every player in the world over Steam P2P.
  local opts = { audio = audioMode }
  if audioDelay >= 0 then opts.audioDelay = audioDelay end
  local ok, err = yt.watch(it.id, opts)
  if ok then
    playing = true
    toast = nil
    playKeyPrev = nil
    log("YT player start: " .. it.title .. " [audio=" .. audioMode
      .. " delay=" .. delayLabel() .. "]")
  else
    toast = "Player failed: " .. tostring(err)
    redraw()
  end
end

local function open_browser(i)
  local it = items[i]
  if not it then return end
  local ok, err = yt.play(it.id)
  toast = ok and ("Opened in browser: " .. it.title) or ("Open failed: " .. tostring(err))
  if ok then log("YT browser: " .. it.title) end
  redraw()
end

function onLoad()
  pcall(display.enableTouchScreen, true)
  run_search(QUERIES[1])
end

local function poll_touch()
  if not display.getTouchData then return end
  local ok, t = pcall(display.getTouchData)
  if not ok or type(t) ~= "table" then
    lastTouchKey = nil
    return
  end
  local key = tostring(t.x) .. "," .. tostring(t.y) .. "," .. tostring(t.state)
  if key == lastTouchKey then return end
  lastTouchKey = key
  if t.state ~= 1 then return end
  if playing then
    sc.player.stop()
    playing = false
    toast = "Stopped"
    redraw()
    return
  end
  local y = LIST_TOP
  local last = math.min(#items, scroll + VISIBLE - 1)
  for i = scroll, last do
    if t.y >= y and t.y < y + CARD_H then
      selected = i
      redraw()
      play(i)
      return
    end
    y = y + CARD_H
  end
end

function onPowerLoss()
  if playing then
    playing = false
    sc.player.stop()
  end
end

function onDestroy()
  playing = false
  sc.player.stop()
end

function onUpdate()
  tick = tick + 1
  poll_touch()
  if playing then
    if tick % 10 == 0 then
      local st = sc.player.status()
      if st == "ended" or st == "stopped" or st == "idle" or st == "unavailable"
          or st:sub(1, 6) == "error:" then
        playing = false
        toast = "Playback: " .. st
        redraw()
      elseif st ~= "playing" then
        display.clear("0f0f0f")
        display.drawFilledRect(1, 1, W, 24, "cc0000")
        display.drawText(6, 6, "YouTube Player", "ffffff", FONT, 140, false)
        display.drawText(6, 44, "Loading: " .. tostring(st), "ffff66", FONT, W - 12, true)
        local it = items[selected]
        if it then
          display.drawText(6, 70, it.title or "", "ffffff", FONT, W - 12, true)
        end
        display.drawText(6, 96, "audio: " .. audioMode .. "  delay: " .. delayLabel(),
          "9fb7d9", FONT, W - 12, false)
        display.drawText(4, H - 12, "tap / q cancel  [ ] delay  a auto", "9fb7d9", FONT, W - 8, false)
        display.update()
      end
    end
    if keyboard then
      local ok, pressed = pcall(keyboard.isPressed)
      if ok and pressed == true then
        local okK, key = pcall(keyboard.getLatestKeystroke)
        if okK and key and key ~= "" and key ~= playKeyPrev then
          playKeyPrev = key
          if key == "q" then
            sc.player.stop()
            playing = false
            toast = "Stopped"
            redraw()
          elseif key == "[" or key == "]" then
            local base = audioDelay
            if base < 0 then base = 0.2 end
            local step = (key == "]") and 0.1 or -0.1
            setDelay(math.max(0, base + step))
          elseif key == "a" then
            setDelay(-1)
          end
        end
      else
        playKeyPrev = nil
      end
    end
    return
  end
  if keyboard then
    local ok, pressed = pcall(keyboard.isPressed)
    if ok and pressed == true then
      local okK, key = pcall(keyboard.getLatestKeystroke)
      if okK and key and key ~= "" and key ~= lastKey then
        lastKey = key
        if key == "1" then run_search(QUERIES[1])
        elseif key == "2" then run_search(QUERIES[2])
        elseif key == "3" then run_search(QUERIES[3])
        elseif key == "4" then run_search(QUERIES[4])
        elseif key == "w" then
          if selected > 1 then selected = selected - 1 end
          if selected < scroll then scroll = selected end
          redraw()
        elseif key == "s" then
          if selected < #items then selected = selected + 1 end
          if selected > scroll + VISIBLE - 1 then scroll = selected - VISIBLE + 1 end
          redraw()
        elseif key == "e" or key == "return" or key == "enter" then
          play(selected)
        elseif key == "b" then
          open_browser(selected)
        elseif key == "r" then
          run_search(query)
        elseif key == "m" then
          cycleAudioMode()
          redraw()
        end
      end
    else
      lastKey = nil
    end
  end
  if tick % 100 == 0 then redraw() end
end
