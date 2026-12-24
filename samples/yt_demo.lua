-- ============================================================================
-- SCX YouTube Browser & Watch-Page Demo (single-file, embedded YT library)
--
-- Starts by loading the official YouTube homepage (https://www.youtube.com/).
-- If YouTube serves an empty logged-out feed nudge to plain HTTP clients,
-- the page keeps the official https://www.youtube.com/ layout and loads
-- popular videos ("trending now") automatically.
--
-- Opening a video switches to a YouTube-style watch page:
--   - Header with [ < Back ] button, YouTube logo, audio mode and delay badges
--   - 16:9 player sub-rectangle (sc.player.play with x, y, w, h) in the main
--     column on the left (single column when W < 320)
--   - Progress bar (pos / dur), control buttons (Play/Pause, -5s, +5s, Vol-/+),
--     video title, channel and views underneath the player
--   - Recommendations ("Up next") on the right (or below on narrow screens),
--     loaded from the real watch page lockupViewModel entries
--
-- While playing/paused on the watch page, Lua NEVER clears the screen or draws
-- inside the video rectangle: only the UI regions around it are redrawn.
--
-- Keyboard controls:
--   Home:  0/h home  1-4 presets  w/s/up/down select  e/Enter/Space watch
--          o/b open in browser  r reload  m audio mode
--   Watch: Space/k pause/resume   Left/Right (or j/l) seek -/+ 5 s
--          Up/Down (or -/+) volume -/+ 10%   n/p next/prev video
--          b/Esc/BackSpace back to home   q stop   m audio mode
--          [ / ] audio delay -/+ 0.1 s   a auto delay   o browser
--
-- Touch controls:
--   Home:  filter chips, audio pill, video cards, scroll buttons
--   Watch: video area = pause/resume, progress bar = seek, buttons = back /
--          play-pause / -5s / +5s / Vol- / Vol+ / Prev / Next / audio mode,
--          recommendation cards = switch video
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
  end):gsub("\\u0026", "&")
    :gsub("\\u003c", "<")
    :gsub("\\u003e", ">")
    :gsub("\\u0027", "'")
    :gsub("\\u2019", "'")
    :gsub("\\u2018", "'")
    :gsub("\\u201c", '"')
    :gsub("\\u201d", '"')
    :gsub("\\u2013", "-")
    :gsub("\\u2014", "-"))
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

function YT.homeUrl()
  return "https://www.youtube.com/"
end

function YT.searchUrl(query)
  return "https://www.youtube.com/results?search_query=" .. url_encode(query or "")
end

function YT.watchUrl(id)
  return "https://www.youtube.com/watch?v=" .. tostring(id)
end

function YT.thumbnailUrl(id, quality)
  quality = quality or "mqdefault"
  return "https://i.ytimg.com/vi/" .. tostring(id) .. "/" .. quality .. ".jpg"
end

function YT.extractId(url)
  if type(url) ~= "string" then return nil end
  return url:match("[?&]v=([%w_-]+)")
    or url:match("youtu%.be/([%w_-]+)")
    or url:match("/shorts/([%w_-]+)")
    or url:match("/embed/([%w_-]+)")
end

local function parse_lockup_meta(chunk)
  local channel, views, published = nil, nil, nil
  local rs = string.find(chunk, '"metadataRows":[', 1, true)
  if not rs then return channel, views, published end
  local tail = string.sub(chunk, rs, math.min(#chunk, rs + 1800))
  local texts = {}
  local p = 1
  while #texts < 5 do
    local s, e = string.find(tail, '"text":{"content":"', p, true)
    if not s then break end
    local i = e + 1
    local len = #tail
    local val = nil
    while i <= len do
      local ch = tail:sub(i, i)
      if ch == '\\' then
        i = i + 2
      elseif ch == '"' then
        val = tail:sub(e + 1, i - 1)
        break
      else
        i = i + 1
      end
    end
    if not val then break end
    texts[#texts + 1] = json_unescape(val)
    p = i + 1
  end
  channel = texts[1]
  views = texts[2]
  published = texts[3]
  return channel, views, published
end

-- Parses YouTube HTML (both legacy videoRenderer and newer lockupViewModel)
-- into a deduplicated list: { id, title, channel, length, views, published, thumb, url }.
function YT.parseVideos(html, excludeId)
  local out = {}
  if type(html) ~= "string" then return out end
  local seen = {}
  if excludeId and excludeId ~= "" then seen[excludeId] = true end
  local hlen = #html

  -- 1) videoRenderer (results pages, some browse pages)
  local needle1 = '"videoRenderer":{'
  local pos = 1
  while #out < 60 do
    local s = string.find(html, needle1, pos, true)
    if not s then break end
    local chunk = string.sub(html, s, math.min(hlen, s + 3800))
    local id = chunk:match('"videoId":"([%w_-]+)"')
    if id and #id == 11 and not seen[id] then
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
          url = YT.watchUrl(id),
        }
      end
    end
    pos = s + #needle1
  end

  -- 2) lockupViewModel (official watch-page recommendations & newer feeds)
  local needle2 = '"lockupViewModel":{'
  pos = 1
  while #out < 60 do
    local s = string.find(html, needle2, pos, true)
    if not s then break end
    local chunk = string.sub(html, s, math.min(hlen, s + 10000))
    local id = chunk:match('"contentId":"([%w_-]+)"')
    if id and #id == 11 and not seen[id] then
      local title = match_json_string(chunk, '"title":{"content":"')
      if title then
        seen[id] = true
        local length = match_json_string(chunk, '"thumbnailBadgeViewModel":{"text":"')
        local channel, views, published = parse_lockup_meta(chunk)
        out[#out + 1] = {
          id = id,
          title = json_unescape(title),
          channel = channel,
          length = length,
          views = views,
          published = published,
          thumb = YT.thumbnailUrl(id),
          url = YT.watchUrl(id),
        }
      end
    end
    pos = s + #needle2
  end

  return out
end

YT.parseSearch = YT.parseVideos

function YT.extractNudge(html)
  if type(html) ~= "string" then return nil end
  local s = string.find(html, '"feedNudgeRenderer":{', 1, true)
  if not s then return nil end
  local chunk = string.sub(html, s, math.min(#html, s + 1200))
  local t = match_json_string(chunk, '"title":{"runs":%[{"text":"')
  return t and json_unescape(t) or nil
end

function YT.home(callback)
  return sc.http.get(YT.homeUrl(), function(ok, status, body)
    if not ok then
      callback(false, nil, tostring(body), status, 0, nil)
      return
    end
    local items = YT.parseVideos(body)
    local nudge = YT.extractNudge(body)
    callback(true, items, nil, status, #body, nudge)
  end, 20000)
end

function YT.search(query, callback)
  return sc.http.get(YT.searchUrl(query), function(ok, status, body)
    if not ok then
      callback(false, nil, tostring(body), status, 0)
      return
    end
    local items = YT.parseVideos(body)
    callback(true, items, nil, status, #body)
  end, 20000)
end

function YT.trending(callback)
  return YT.search("trending now", callback)
end

function YT.watchPage(id, callback)
  return sc.http.get(YT.watchUrl(id), function(ok, status, body)
    if not ok then
      callback(false, nil, tostring(body), status, 0)
      return
    end
    local recs = YT.parseVideos(body, id)
    callback(true, recs, nil, status, #body)
  end, 20000)
end

function YT.fetchThumbnail(id, callback, quality)
  return sc.http.get(YT.thumbnailUrl(id, quality), function(ok, status, body)
    if ok and type(body) == "string" and #body > 0 then
      callback(true, body, status)
    else
      callback(false, nil, tostring(body))
    end
  end, 15000)
end

function YT.oembed(id, callback)
  local url = "https://www.youtube.com/oembed?format=json&url=" ..
    url_encode(YT.watchUrl(id))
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

function YT.play(idOrUrl)
  local id = YT.extractId(idOrUrl) or idOrUrl
  if type(id) ~= "string" or id == "" then return nil, "bad video id" end
  if not sc.openUrl then return nil, "sc.openUrl is not available" end
  return sc.openUrl(YT.watchUrl(id))
end

function YT.watch(idOrUrl, opts)
  local id = YT.extractId(idOrUrl) or idOrUrl
  if type(id) ~= "string" or id == "" then return nil, "bad video id" end
  if not sc.player then return nil, "sc.player is not available (update scx-host)" end
  return sc.player.play(YT.watchUrl(id), opts)
end

-- ============================================================================
-- App State & Constants (grouped into tables to stay well below 200 locals)
-- ============================================================================
local display = sc.getDisplays()[1]
assert(display, "Connect a Display")
local W, H = display.getDimensions()
local keyboard = sc.getKeyboards()[1]
local terminal = sc.getTerminals()[1]

local FONT = "Lexis"
local COL = {
  bg = "0f0f0f",
  hdr = "181818",
  bar = "222222",
  card = "181818",
  cardSel = "272727",
  accent = "ff0000",
  sel = "e95420",
  btn = "2a2a2a",
  btnHi = "3d3d3d",
  text = "ffffff",
  muted = "aaaaaa",
  blue = "9fb7d9",
  gold = "c9b458",
  yellow = "ffff66",
  track = "444444",
  prog = "ff0000",
}

local PRESETS = {
  { key = "0", label = "Home", query = nil },
  { key = "1", label = "Scrap", query = "scrap mechanic" },
  { key = "2", label = "YouTube", query = "youtube" },
  { key = "3", label = "Trailm", query = "trailmakers" },
  { key = "4", label = "Music", query = "music" },
}
local AUDIO_MODES = { "net", "pc", "speaker", "both", "none" }

local S = {
  view = "home",         -- "home" | "watch"
  url = YT.homeUrl(),
  chipIdx = 1,
  items = {},
  selected = 1,
  scroll = 1,
  loading = false,
  status = "",
  toast = nil,
  thumbs = {},
  pendingThumb = {},
  feedGen = 0,
  feedHttpId = nil,
  watchGen = 0,
  watchHttpId = nil,
  oembedHttpId = nil,
  current = nil,
  recs = {},
  recScroll = 1,
  audioMode = "net",
  audioDelay = -1,       -- seconds, -1 = auto
  volume = 1.0,
  lastState = { status = "idle", pos = 0, dur = 0, paused = false },
  lastCtrlKey = "",
  lastKey = nil,
  lastTouchKey = nil,
  tick = 0,
}

local UI = {
  homeHits = {},
  watchHits = {},
  layout = nil,
}

local function log(msg)
  if terminal then pcall(terminal.send, msg) end
  if sc.console and sc.console.log then pcall(sc.console.log, "[yt] %s", tostring(msg)) end
end

local function delayLabel()
  if S.audioDelay >= 0 then return string.format("%.1fs", S.audioDelay) end
  return "auto"
end

local function fmtTime(sec)
  sec = tonumber(sec) or 0
  if sec < 0 then sec = 0 end
  local total = math.floor(sec + 0.5)
  local h = math.floor(total / 3600)
  local m = math.floor((total % 3600) / 60)
  local s = total % 60
  if h > 0 then
    return string.format("%d:%02d:%02d", h, m, s)
  end
  return string.format("%d:%02d", m, s)
end

local function truncChars(s, maxLen)
  s = tostring(s or "")
  if #s <= maxLen or maxLen < 4 then return s end
  return s:sub(1, maxLen - 2) .. ".."
end

local function hitTest(list, tx, ty)
  for i = 1, #list do
    local b = list[i]
    if tx >= b.x and tx < b.x + b.w and ty >= b.y and ty < b.y + b.h then
      return b
    end
  end
  return nil
end

local function addHit(list, id, x, y, w, h, data)
  list[#list + 1] = { id = id, x = x, y = y, w = w, h = h, data = data }
end

local function drawLogo(x, y, showText)
  display.drawFilledRect(x, y, 18, 12, COL.accent)
  display.drawFilledTriangle(x + 7, y + 3, x + 7, y + 9, x + 13, y + 6, COL.text)
  if showText then
    display.drawText(x + 21, y + 2, "YouTube", COL.text, FONT, 56, false)
  end
end

local function ensureThumb(id, onReady)
  if not id or S.thumbs[id] or S.pendingThumb[id] then return end
  S.pendingThumb[id] = true
  YT.fetchThumbnail(id, function(ok, bytes)
    S.pendingThumb[id] = nil
    if ok then
      S.thumbs[id] = bytes
      if onReady then onReady() end
    end
  end)
end

local function computeWatchLayout()
  local hdrH = (H >= 180) and 20 or 16
  local pad = 4
  if W >= 320 then
    -- Two-column YouTube watch layout: player + info + controls left, Up next right
    local leftW = math.floor((W - pad * 3) * 0.64)
    local rightX = pad + leftW + pad
    local rightW = W - rightX - pad
    local ctrlH = 34
    local infoH = math.max(30, math.min(54, H - hdrH - ctrlH - pad * 4 - 72))
    local maxVH = math.max(40, H - hdrH - ctrlH - infoH - pad * 4)
    local vw = leftW
    local vh = math.floor(vw * 9 / 16)
    if vh > maxVH then
      vh = maxVH
      vw = math.floor(vh * 16 / 9)
    end
    vw = math.max(32, vw)
    vh = math.max(18, vh)
    local vx = pad + math.floor((leftW - vw) / 2)
    local vy = hdrH + pad
    local ctrlY = vy + vh + 2
    local infoY = ctrlY + ctrlH + 2
    local recTop = hdrH + pad + 12
    local recCardH = (H >= 200) and 40 or 32
    local recVisible = math.max(1, math.floor((H - recTop - pad) / recCardH))
    return {
      twoCol = true,
      hdrH = hdrH,
      pad = pad,
      leftX = pad,
      leftW = leftW,
      vx = vx, vy = vy, vw = vw, vh = vh,
      ctrlX = pad, ctrlY = ctrlY, ctrlW = leftW, ctrlH = ctrlH,
      infoX = pad, infoY = infoY, infoW = leftW, infoH = math.max(12, H - infoY - pad),
      recX = rightX, recY = hdrH + pad, recW = rightW, recH = H - hdrH - pad * 2,
      recTop = recTop, recCardH = recCardH, recVisible = recVisible,
    }
  else
    -- Single-column narrow layout: player top, controls + info middle, Up next below
    local pad2 = 2
    local innerW = W - pad2 * 2
    local ctrlH = 30
    local infoH = 22
    local maxVH = math.max(36, math.floor(H * 0.44))
    local vw = innerW
    local vh = math.floor(vw * 9 / 16)
    if vh > maxVH then
      vh = maxVH
      vw = math.floor(vh * 16 / 9)
    end
    vw = math.max(32, vw)
    vh = math.max(18, vh)
    local vx = pad2 + math.floor((innerW - vw) / 2)
    local vy = hdrH + pad2
    local ctrlY = vy + vh + 2
    local infoY = ctrlY + ctrlH + 1
    local recY = infoY + infoH + 2
    local recTop = recY + 11
    local recCardH = 28
    local recVisible = math.max(1, math.floor((H - recTop - 2) / recCardH))
    return {
      twoCol = false,
      hdrH = hdrH,
      pad = pad2,
      leftX = pad2,
      leftW = innerW,
      vx = vx, vy = vy, vw = vw, vh = vh,
      ctrlX = pad2, ctrlY = ctrlY, ctrlW = innerW, ctrlH = ctrlH,
      infoX = pad2, infoY = infoY, infoW = innerW, infoH = infoH,
      recX = pad2, recY = recY, recW = innerW, recH = math.max(0, H - recY - 2),
      recTop = recTop, recCardH = recCardH, recVisible = recVisible,
    }
  end
end

-- Forward declarations for callbacks
local redrawHome
local redrawWatchAll
local redrawWatchHeader
local redrawWatchControls
local redrawWatchInfo
local redrawWatchRecs
local openWatch

-- ============================================================================
-- Home / Search UI
-- ============================================================================
local function homeMetrics()
  local hdrH = (H >= 180) and 22 or 18
  local chipY = hdrH + 3
  local chipH = 14
  local listTop = chipY + chipH + 12
  local footH = 14
  local listH = math.max(32, H - listTop - footH)
  local cols = (W >= 320) and 2 or 1
  local cardH = (cols == 2) and math.min(96, math.max(66, math.floor(listH / 2))) or 46
  local rows = math.max(1, math.floor(listH / cardH))
  return {
    hdrH = hdrH, chipY = chipY, chipH = chipH,
    listTop = listTop, footH = footH, cols = cols,
    cardH = cardH, rows = rows, visible = rows * cols,
  }
end

local function drawThumbBox(x, y, w, h, bytes, lengthText)
  display.drawFilledRect(x, y, w, h, "101010")
  if bytes and #bytes > 0 then
    pcall(display.drawJpeg, x, y, w, h, bytes)
  else
    display.drawFilledRect(x + math.floor(w / 2) - 6, y + math.floor(h / 2) - 4, 12, 8, "333333")
  end
  if lengthText and lengthText ~= "" and w >= 28 and h >= 18 then
    local bw = math.min(w - 2, #lengthText * 6 + 4)
    display.drawFilledRect(x + w - bw - 1, y + h - 10, bw, 9, "000000")
    display.drawText(x + w - bw + 1, y + h - 9, lengthText, COL.text, FONT, bw, false)
  end
end

local function drawHomeCard(x, y, w, h, item, selected, twoCol)
  local bg = selected and COL.cardSel or COL.card
  display.drawFilledRect(x, y, w, h, bg)
  if selected then display.drawRect(x, y, w, h, COL.sel) end
  if twoCol then
    local titleH = 22
    local th = math.max(24, h - titleH - 4)
    local tw = math.floor(th * 16 / 9)
    if tw > w - 6 then
      tw = w - 6
      th = math.floor(tw * 9 / 16)
    end
    local tx = x + math.floor((w - tw) / 2)
    drawThumbBox(tx, y + 2, tw, th, S.thumbs[item.id], item.length)
    display.drawText(x + 3, y + th + 4, truncChars(item.title or "?", math.floor((w - 6) / 6)),
      COL.text, FONT, w - 6, false)
    local meta = (item.channel or "")
    if item.views and item.views ~= "" then
      meta = (meta ~= "" and (meta .. " | ") or "") .. item.views
    end
    display.drawText(x + 3, y + th + 13, truncChars(meta, math.floor((w - 6) / 6)),
      COL.muted, FONT, w - 6, false)
  else
    local ih = h - 6
    local iw = math.floor(ih * 16 / 9)
    if iw > math.floor(w * 0.42) then iw = math.floor(w * 0.42) end
    drawThumbBox(x + 3, y + 3, iw, ih, S.thumbs[item.id], item.length)
    local tx = x + iw + 7
    local tw = w - iw - 10
    display.drawText(tx, y + 3, truncChars(item.title or "?", math.max(8, math.floor(tw / 6) * 2)),
      COL.text, FONT, tw, true)
    local meta = (item.channel or "") .. (item.views and ("  " .. item.views) or "")
    display.drawText(tx, y + h - 11, truncChars(meta, math.max(6, math.floor(tw / 6))),
      COL.muted, FONT, tw, false)
  end
end

redrawHome = function()
  if S.view ~= "home" then return end
  local m = homeMetrics()
  UI.homeHits = {}
  display.clear(COL.bg)

  -- Header with official YouTube badge + URL bar + audio mode pill
  display.drawFilledRect(1, 1, W, m.hdrH, COL.hdr)
  drawLogo(4, math.floor((m.hdrH - 12) / 2) + 1, W >= 180)
  local pillW = 46
  local pillX = W - pillW - 3
  display.drawFilledRect(pillX, 3, pillW, m.hdrH - 5, COL.btn)
  display.drawText(pillX + 4, math.floor((m.hdrH - 8) / 2) + 1,
    S.audioMode, COL.blue, FONT, pillW - 6, false)
  addHit(UI.homeHits, "audio", pillX, 1, pillW, m.hdrH)

  local urlX = (W >= 180) and 74 or 26
  local urlW = pillX - urlX - 4
  if urlW > 30 then
    display.drawFilledRect(urlX, 3, urlW, m.hdrH - 5, COL.bar)
    display.drawText(urlX + 4, math.floor((m.hdrH - 8) / 2) + 1,
      truncChars(S.url, math.max(8, math.floor((urlW - 8) / 6))), COL.muted, FONT, urlW - 6, false)
  end

  -- Preset filter chips row
  local cx = 4
  for i = 1, #PRESETS do
    local p = PRESETS[i]
    local label = p.key .. ":" .. p.label
    local cw = #label * 6 + 8
    if cx + cw > W - 26 then break end
    local act = (i == S.chipIdx)
    display.drawFilledRect(cx, m.chipY, cw, m.chipH, act and COL.text or COL.btn)
    display.drawText(cx + 4, m.chipY + 3, label, act and COL.bg or COL.text, FONT, cw - 4, false)
    addHit(UI.homeHits, "chip", cx, m.chipY, cw, m.chipH, i)
    cx = cx + cw + 3
  end

  -- Scroll buttons on narrow screens / touch
  if #S.items > m.visible then
    display.drawFilledRect(W - 24, m.chipY, 10, m.chipH, COL.btn)
    display.drawText(W - 22, m.chipY + 3, "^", COL.text, FONT, 8, false)
    addHit(UI.homeHits, "scrollUp", W - 24, m.chipY, 10, m.chipH)
    display.drawFilledRect(W - 12, m.chipY, 10, m.chipH, COL.btn)
    display.drawText(W - 10, m.chipY + 3, "v", COL.text, FONT, 8, false)
    addHit(UI.homeHits, "scrollDown", W - 12, m.chipY, 10, m.chipH)
  end

  local stTxt = S.loading and ("Loading " .. S.url .. "...") or S.status
  display.drawText(4, m.chipY + m.chipH + 2, truncChars(stTxt, math.floor((W - 8) / 6)),
    S.loading and COL.yellow or COL.blue, FONT, W - 8, false)

  if #S.items == 0 and not S.loading then
    display.drawText(8, m.listTop + 12, "No videos loaded. Press r or 1-4.", COL.text, FONT, W - 16, true)
  end

  local last = math.min(#S.items, S.scroll + m.visible - 1)
  local cardW = (m.cols == 2) and math.floor((W - 10) / 2) or (W - 4)
  for idx = S.scroll, last do
    local slot = idx - S.scroll
    local r = math.floor(slot / m.cols)
    local c = slot % m.cols
    local x = (m.cols == 2) and (4 + c * (cardW + 2)) or 2
    local y = m.listTop + r * m.cardH
    local it = S.items[idx]
    if it then
      ensureThumb(it.id, redrawHome)
      drawHomeCard(x, y, cardW, m.cardH - 2, it, idx == S.selected, m.cols == 2)
      addHit(UI.homeHits, "card", x, y, cardW, m.cardH - 2, idx)
    end
  end

  display.drawFilledRect(1, H - m.footH + 1, W, m.footH, COL.hdr)
  local foot = S.toast or ("0:home 1-4:search w/s:sel e:watch m:" .. S.audioMode .. " r:reload")
  display.drawText(4, H - m.footH + 4, truncChars(foot, math.floor((W - 8) / 6)),
    COL.muted, FONT, W - 8, false)
  display.update()
end

-- ============================================================================
-- Watch Page Partial Redraws (NEVER touch the video rectangle!)
-- ============================================================================
local function rebuildWatchHits()
  local L = UI.layout
  if not L then return end
  UI.watchHits = {}
  -- Header buttons
  addHit(UI.watchHits, "back", 2, 1, 46, L.hdrH)
  addHit(UI.watchHits, "audio", W - 46, 1, 44, L.hdrH)
  -- Video tap -> toggle pause
  addHit(UI.watchHits, "video", L.vx, L.vy, L.vw, L.vh)
  -- Progress bar -> seek
  addHit(UI.watchHits, "seekbar", L.ctrlX + 2, L.ctrlY, L.ctrlW - 4, 11)
  -- Control row buttons
  local by = L.ctrlY + 13
  local bh = math.max(13, L.ctrlH - 14)
  local bx = L.ctrlX + 2
  local compact = (L.ctrlW < 230)
  local btns = compact and {
    { id = "toggle", label = "||", w = 22 },
    { id = "back5",  label = "-5", w = 22 },
    { id = "fwd5",   label = "+5", w = 22 },
    { id = "vdown",  label = "V-", w = 22 },
    { id = "vup",    label = "V+", w = 22 },
    { id = "prev",   label = "<",  w = 16 },
    { id = "next",   label = ">",  w = 16 },
  } or {
    { id = "toggle", label = "P/||", w = 32 },
    { id = "back5",  label = "-5s",  w = 28 },
    { id = "fwd5",   label = "+5s",  w = 28 },
    { id = "prev",   label = "Prev", w = 32 },
    { id = "next",   label = "Next", w = 32 },
    { id = "vdown",  label = "V-",   w = 24 },
    { id = "vup",    label = "V+",   w = 24 },
  }
  for i = 1, #btns do
    local b = btns[i]
    if bx + b.w > L.ctrlX + L.ctrlW - 2 then break end
    addHit(UI.watchHits, b.id, bx, by, b.w, bh, b.label)
    bx = bx + b.w + 2
  end
  -- Recommendation cards
  local last = math.min(#S.recs, S.recScroll + L.recVisible - 1)
  local ry = L.recTop
  for i = S.recScroll, last do
    addHit(UI.watchHits, "rec", L.recX, ry, L.recW, L.recCardH - 2, i)
    ry = ry + L.recCardH
  end
end

redrawWatchHeader = function(doUpdate)
  if S.view ~= "watch" or not UI.layout then return end
  local L = UI.layout
  display.drawFilledRect(1, 1, W, L.hdrH, COL.hdr)
  display.drawFilledRect(2, 2, 44, L.hdrH - 3, COL.btn)
  display.drawText(6, math.floor((L.hdrH - 8) / 2) + 1, "< Back", COL.text, FONT, 40, false)
  if W >= 180 then
    drawLogo(52, math.floor((L.hdrH - 12) / 2) + 1, W >= 240)
  end
  if W >= 300 then
    local dl = "dly:" .. delayLabel()
    display.drawText(W - 108, math.floor((L.hdrH - 8) / 2) + 1, dl, COL.muted, FONT, 60, false)
  end
  display.drawFilledRect(W - 46, 2, 44, L.hdrH - 3, COL.btn)
  display.drawText(W - 42, math.floor((L.hdrH - 8) / 2) + 1, S.audioMode, COL.blue, FONT, 40, false)
  if doUpdate ~= false then display.update() end
end

redrawWatchControls = function(doUpdate)
  if S.view ~= "watch" or not UI.layout then return end
  local L = UI.layout
  local st = S.lastState or { status = "idle", pos = 0, dur = 0, paused = false }
  display.drawFilledRect(L.ctrlX, L.ctrlY, L.ctrlW, L.ctrlH, COL.bg)

  -- Progress bar + time label
  local barX = L.ctrlX + 2
  local barY = L.ctrlY + 3
  local barW = L.ctrlW - 4
  local barH = 5
  display.drawFilledRect(barX, barY, barW, barH, COL.track)
  local frac = 0
  if st.dur and st.dur > 0 then
    frac = math.max(0, math.min(1, (st.pos or 0) / st.dur))
  end
  local fillW = math.floor(barW * frac)
  if fillW > 0 then
    display.drawFilledRect(barX, barY, fillW, barH, COL.prog)
  end
  if st.dur and st.dur > 0 then
    local kx = math.max(barX, math.min(barX + barW - 3, barX + fillW - 1))
    display.drawFilledRect(kx, barY - 1, 3, barH + 2, COL.text)
  end

  -- Buttons row
  for i = 1, #UI.watchHits do
    local b = UI.watchHits[i]
    if b.id == "toggle" or b.id == "back5" or b.id == "fwd5"
        or b.id == "prev" or b.id == "next" or b.id == "vdown" or b.id == "vup" then
      local lbl = b.data or b.id
      if b.id == "toggle" then
        lbl = st.paused and ">" or "||"
      end
      display.drawFilledRect(b.x, b.y, b.w, b.h, COL.btn)
      display.drawText(b.x + 3, b.y + math.floor((b.h - 8) / 2), lbl, COL.text, FONT, b.w - 3, false)
    end
  end

  -- Status / Volume / Time readout at right of buttons
  local infoStr = fmtTime(st.pos) .. "/" .. fmtTime(st.dur) .. " "
    .. tostring(math.floor(S.volume * 100 + 0.5)) .. "%"
  if st.status ~= "playing" and st.status ~= "paused" then
    infoStr = truncChars(st.status, 18) .. " " .. infoStr
  end
  local txtW = math.min(L.ctrlW - 8, #infoStr * 6 + 2)
  local txtX = L.ctrlX + L.ctrlW - txtW - 2
  if L.ctrlW >= 250 then
    display.drawText(txtX, L.ctrlY + 16, infoStr,
      st.paused and COL.yellow or COL.muted, FONT, txtW + 4, false)
  else
    display.drawText(barX, L.ctrlY + 15, "", COL.muted, FONT, 4, false)
    if txtX > L.ctrlX + 135 then
      display.drawText(txtX, L.ctrlY + 16, infoStr, COL.muted, FONT, txtW + 4, false)
    end
  end
  if doUpdate ~= false then display.update() end
end

redrawWatchInfo = function(doUpdate)
  if S.view ~= "watch" or not UI.layout then return end
  local L = UI.layout
  display.drawFilledRect(L.infoX, L.infoY, L.infoW, L.infoH, COL.bg)
  local it = S.current
  if not it then
    if doUpdate ~= false then display.update() end
    return
  end
  local chars = math.max(10, math.floor((L.infoW - 4) / 6))
  display.drawText(L.infoX + 2, L.infoY + 1,
    truncChars(it.title or it.id, chars * (L.twoCol and 2 or 1)),
    COL.text, FONT, L.infoW - 4, L.twoCol)
  local meta = (it.channel or "")
  if it.views and it.views ~= "" then
    meta = (meta ~= "" and (meta .. "  |  ") or "") .. it.views
  end
  local st = S.lastState or {}
  local metaY = L.infoY + (L.twoCol and 22 or 11)
  if metaY + 8 < L.infoY + L.infoH then
    display.drawText(L.infoX + 2, metaY, truncChars(meta, chars), COL.blue, FONT, L.infoW - 4, false)
  end
  if L.twoCol and metaY + 18 < L.infoY + L.infoH then
    local hint = S.toast or ("Space:P/|| <-/->:5s Up/Dn:Vol n/p:vid b:back m:" .. S.audioMode
      .. " [ ]:dly(" .. delayLabel() .. ")")
    display.drawText(L.infoX + 2, metaY + 12, truncChars(hint, chars),
      st.paused and COL.yellow or COL.muted, FONT, L.infoW - 4, false)
  end
  if doUpdate ~= false then display.update() end
end

redrawWatchRecs = function(doUpdate)
  if S.view ~= "watch" or not UI.layout then return end
  local L = UI.layout
  if L.recH < 16 then return end
  display.drawFilledRect(L.recX, L.recY, L.recW, L.recH, COL.bg)
  display.drawText(L.recX + 2, L.recY + 1, "Up next (" .. #S.recs .. ")",
    COL.text, FONT, L.recW - 4, false)
  local last = math.min(#S.recs, S.recScroll + L.recVisible - 1)
  local ry = L.recTop
  for i = S.recScroll, last do
    local it = S.recs[i]
    if it then
      ensureThumb(it.id, redrawWatchRecs)
      local rh = L.recCardH - 2
      local isCur = (S.current and S.current.id == it.id)
      display.drawFilledRect(L.recX, ry, L.recW, rh, isCur and COL.cardSel or COL.card)
      if isCur then display.drawRect(L.recX, ry, L.recW, rh, COL.sel) end
      local ih = rh - 4
      local iw = math.floor(ih * 16 / 9)
      if iw > math.floor(L.recW * 0.45) then iw = math.floor(L.recW * 0.45) end
      drawThumbBox(L.recX + 2, ry + 2, iw, ih, S.thumbs[it.id], it.length)
      local tx = L.recX + iw + 5
      local tw = L.recW - iw - 7
      local maxC = math.max(5, math.floor(tw / 6))
      display.drawText(tx, ry + 2, truncChars(it.title or "?", maxC), COL.text, FONT, tw, false)
      if rh >= 26 then
        display.drawText(tx, ry + 12, truncChars(it.channel or "", maxC), COL.muted, FONT, tw, false)
      end
      if rh >= 36 and it.views then
        display.drawText(tx, ry + 22, truncChars(it.views, maxC), COL.gold, FONT, tw, false)
      end
      ry = ry + L.recCardH
    end
  end
  rebuildWatchHits()
  if doUpdate ~= false then display.update() end
end

redrawWatchAll = function()
  if S.view ~= "watch" then return end
  UI.layout = computeWatchLayout()
  rebuildWatchHits()
  -- Single full clear ONLY when entering watch view (before player frames flow)
  display.clear(COL.bg)
  local L = UI.layout
  -- Black backdrop for video area until host writes the first decoded frame
  display.drawFilledRect(L.vx, L.vy, L.vw, L.vh, "000000")
  display.drawText(L.vx + 6, L.vy + math.floor(L.vh / 2) - 4,
    "Loading video...", COL.yellow, FONT, L.vw - 12, false)
  redrawWatchHeader(false)
  redrawWatchControls(false)
  redrawWatchInfo(false)
  redrawWatchRecs(false)
  display.update()
end

-- ============================================================================
-- Actions (Navigation, Feeds, Playback Controls)
-- ============================================================================
local function cancelFeedReq()
  if S.feedHttpId and sc.http and sc.http.cancel then
    pcall(sc.http.cancel, S.feedHttpId)
  end
  S.feedHttpId = nil
end

local function cancelWatchReqs()
  if S.watchHttpId and sc.http and sc.http.cancel then
    pcall(sc.http.cancel, S.watchHttpId)
  end
  if S.oembedHttpId and sc.http and sc.http.cancel then
    pcall(sc.http.cancel, S.oembedHttpId)
  end
  S.watchHttpId = nil
  S.oembedHttpId = nil
end

local function loadSearch(query, chipIdx, keepUrl)
  cancelFeedReq()
  S.feedGen = S.feedGen + 1
  local gen = S.feedGen
  S.chipIdx = chipIdx or S.chipIdx
  if not keepUrl then S.url = YT.searchUrl(query) end
  S.loading = true
  S.status = "GET " .. query
  S.toast = nil
  S.items = {}
  S.selected = 1
  S.scroll = 1
  redrawHome()
  S.feedHttpId = YT.search(query, function(ok, list, err, _, bytes)
    if gen ~= S.feedGen then return end
    S.feedHttpId = nil
    S.loading = false
    if ok then
      S.items = list or {}
      S.status = #S.items .. " videos (" .. tostring(bytes) .. " B)"
      log("search '" .. query .. "': " .. #S.items .. " videos")
    else
      S.status = "Error: " .. tostring(err)
      log("search error: " .. tostring(err))
    end
    redrawHome()
  end)
end

local function loadHome()
  cancelFeedReq()
  S.feedGen = S.feedGen + 1
  local gen = S.feedGen
  S.chipIdx = 1
  S.url = YT.homeUrl()
  S.loading = true
  S.status = "GET https://www.youtube.com/"
  S.toast = nil
  S.items = {}
  S.selected = 1
  S.scroll = 1
  redrawHome()
  S.feedHttpId = YT.home(function(ok, list, err, code, bytes, nudge)
    if gen ~= S.feedGen then return end
    S.feedHttpId = nil
    if ok and list and #list > 0 then
      S.loading = false
      S.items = list
      S.status = "YouTube Home: " .. #S.items .. " videos (" .. tostring(bytes) .. " B)"
      log("home loaded: " .. #S.items .. " videos")
      redrawHome()
      return
    end
    log("home HTTP " .. tostring(code) .. " parsed 0 videos"
      .. (nudge and (" (" .. nudge .. ")") or "") .. "; falling back to trending")
    if not ok then
      S.status = "Home err (" .. tostring(err) .. "), loading trending..."
    else
      S.status = "Home feed empty, loading trending..."
    end
    S.feedHttpId = YT.trending(function(ok2, list2, err2, _, bytes2)
      if gen ~= S.feedGen then return end
      S.feedHttpId = nil
      S.loading = false
      if ok2 then
        S.items = list2 or {}
        S.status = "YouTube Home (trending): " .. #S.items .. " videos (" .. tostring(bytes2) .. " B)"
      else
        S.status = "Error: " .. tostring(err2)
      end
      redrawHome()
    end)
  end)
end

local function exitWatch(toastMsg)
  cancelWatchReqs()
  pcall(sc.player.stop)
  S.view = "home"
  S.toast = toastMsg
  S.lastCtrlKey = ""
  redrawHome()
end

local function setDelay(sec)
  S.audioDelay = (sec < 0) and -1 or sec
  pcall(sc.player.setAudioDelay, S.audioDelay)
  S.toast = "delay: " .. delayLabel()
  log("audio delay -> " .. delayLabel())
  if S.view == "watch" then
    redrawWatchHeader()
    redrawWatchInfo()
  else
    redrawHome()
  end
end

local function adjustVolume(delta)
  local v = S.volume + delta
  if v < 0 then v = 0 elseif v > 1 then v = 1 end
  S.volume = math.floor(v * 100 + 0.5) / 100
  pcall(sc.player.setVolume, S.volume)
  S.toast = "vol: " .. tostring(math.floor(S.volume * 100 + 0.5)) .. "%"
  if S.view == "watch" then
    redrawWatchControls()
  end
end

local function cycleAudioMode()
  local idx = 1
  for i = 1, #AUDIO_MODES do
    if AUDIO_MODES[i] == S.audioMode then idx = i end
  end
  S.audioMode = AUDIO_MODES[(idx % #AUDIO_MODES) + 1]
  S.toast = "audio: " .. S.audioMode
  log("audio mode -> " .. S.audioMode)
  if S.view == "watch" then
    redrawWatchHeader()
    if S.current then
      openWatch(S.current)
    end
  else
    redrawHome()
  end
end

local function stepPlaylist(dir)
  if #S.recs == 0 then return end
  local curIdx = 0
  if S.current then
    for i = 1, #S.recs do
      if S.recs[i].id == S.current.id then curIdx = i; break end
    end
  end
  local nxt = curIdx + dir
  if nxt < 1 then nxt = #S.recs elseif nxt > #S.recs then nxt = 1 end
  if S.recs[nxt] then openWatch(S.recs[nxt]) end
end

openWatch = function(item)
  if not item or not item.id then return end
  cancelWatchReqs()
  pcall(sc.player.stop)
  S.watchGen = S.watchGen + 1
  local gen = S.watchGen
  S.view = "watch"
  S.current = item
  S.toast = nil
  S.recScroll = 1
  -- Seed recommendations immediately with the current feed list excluding active video
  local seed = {}
  for i = 1, #S.items do
    if S.items[i].id ~= item.id then seed[#seed + 1] = S.items[i] end
  end
  S.recs = seed
  S.lastState = { status = "starting", pos = 0, dur = 0, paused = false }
  S.lastCtrlKey = ""
  redrawWatchAll()

  local L = UI.layout
  local opts = {
    display = display,
    x = L.vx,
    y = L.vy,
    w = L.vw,
    h = L.vh,
    audio = S.audioMode,
    volume = S.volume,
  }
  if S.audioDelay >= 0 then opts.audioDelay = S.audioDelay end
  local ok, err = YT.watch(item.id, opts)
  if not ok then
    S.toast = "Player err: " .. tostring(err)
    S.lastState = { status = "error", pos = 0, dur = 0, paused = false }
    redrawWatchControls()
    redrawWatchInfo()
  else
    log("watch " .. item.id .. " [" .. L.vw .. "x" .. L.vh .. " @" .. L.vx .. "," .. L.vy .. "]")
  end

  -- Fetch real YouTube watch-page recommendations in background
  S.watchHttpId = YT.watchPage(item.id, function(okW, recs)
    if gen ~= S.watchGen or S.view ~= "watch" then return end
    S.watchHttpId = nil
    if okW and recs and #recs > 0 then
      S.recs = recs
      S.recScroll = 1
      redrawWatchRecs()
    end
  end)

  -- Fill missing title/channel via oEmbed
  if not item.title or item.title == "" or not item.channel or item.channel == "" then
    S.oembedHttpId = YT.oembed(item.id, function(okO, info)
      if gen ~= S.watchGen or S.view ~= "watch" then return end
      S.oembedHttpId = nil
      if okO and info then
        if info.title and (not item.title or item.title == "") then item.title = info.title end
        if info.author_name and (not item.channel or item.channel == "") then item.channel = info.author_name end
        redrawWatchInfo()
      end
    end)
  end
end

local function handleTouch()
  if not display.getTouchData then return end
  local ok, t = pcall(display.getTouchData)
  if not ok or type(t) ~= "table" then
    S.lastTouchKey = nil
    return
  end
  local key = tostring(t.x) .. "," .. tostring(t.y) .. "," .. tostring(t.state)
  if key == S.lastTouchKey then return end
  S.lastTouchKey = key
  if t.state ~= 1 then return end

  if S.view == "home" then
    local b = hitTest(UI.homeHits, t.x, t.y)
    if not b then return end
    local m = homeMetrics()
    if b.id == "audio" then
      cycleAudioMode()
    elseif b.id == "chip" then
      local p = PRESETS[b.data]
      if p then
        if p.query then loadSearch(p.query, b.data) else loadHome() end
      end
    elseif b.id == "scrollUp" then
      S.scroll = math.max(1, S.scroll - m.cols)
      redrawHome()
    elseif b.id == "scrollDown" then
      S.scroll = math.min(math.max(1, #S.items - m.visible + 1), S.scroll + m.cols)
      redrawHome()
    elseif b.id == "card" then
      S.selected = b.data
      openWatch(S.items[b.data])
    end
  else
    local b = hitTest(UI.watchHits, t.x, t.y)
    if not b then return end
    if b.id == "back" then
      exitWatch(nil)
    elseif b.id == "audio" then
      cycleAudioMode()
    elseif b.id == "video" or b.id == "toggle" then
      pcall(sc.player.togglePause)
    elseif b.id == "back5" then
      pcall(sc.player.seekBy, -5)
    elseif b.id == "fwd5" then
      pcall(sc.player.seekBy, 5)
    elseif b.id == "vdown" then
      adjustVolume(-0.1)
    elseif b.id == "vup" then
      adjustVolume(0.1)
    elseif b.id == "prev" then
      stepPlaylist(-1)
    elseif b.id == "next" then
      stepPlaylist(1)
    elseif b.id == "seekbar" then
      local dur = (S.lastState and S.lastState.dur) or sc.player.getDuration()
      if dur and dur > 0 and b.w > 0 then
        local frac = (t.x - b.x) / b.w
        if frac < 0 then frac = 0 elseif frac > 1 then frac = 1 end
        pcall(sc.player.seek, frac * dur)
      end
    elseif b.id == "rec" then
      local it = S.recs[b.data]
      if it then openWatch(it) end
    end
  end
end

local function handleKey(rawKey)
  local k = tostring(rawKey or ""):lower()
  if S.view == "home" then
    local m = homeMetrics()
    if k == "0" or k == "h" then
      loadHome()
    elseif k == "1" or k == "2" or k == "3" or k == "4" then
      local idx = tonumber(k) + 1
      local p = PRESETS[idx]
      if p and p.query then loadSearch(p.query, idx) end
    elseif k == "w" or k == "up" or k == "arrowup" then
      if S.selected > 1 then S.selected = S.selected - 1 end
      if S.selected < S.scroll then S.scroll = S.selected end
      redrawHome()
    elseif k == "s" or k == "down" or k == "arrowdown" then
      if S.selected < #S.items then S.selected = S.selected + 1 end
      if S.selected > S.scroll + m.visible - 1 then
        S.scroll = S.selected - m.visible + 1
      end
      redrawHome()
    elseif k == "e" or k == "return" or k == "enter" or k == " " or k == "space" then
      openWatch(S.items[S.selected])
    elseif k == "o" or k == "b" then
      local it = S.items[S.selected]
      if it then
        local ok, err = YT.play(it.id)
        S.toast = ok and ("Browser: " .. it.id) or ("Err: " .. tostring(err))
        redrawHome()
      end
    elseif k == "r" then
      if S.chipIdx == 1 then
        loadHome()
      else
        local p = PRESETS[S.chipIdx]
        loadSearch((p and p.query) or "scrap mechanic", S.chipIdx)
      end
    elseif k == "m" then
      cycleAudioMode()
    end
  else
    if k == " " or k == "space" or k == "k" then
      pcall(sc.player.togglePause)
    elseif k == "left" or k == "arrowleft" or k == "j" or k == "," then
      pcall(sc.player.seekBy, -5)
    elseif k == "right" or k == "arrowright" or k == "l" or k == "." then
      pcall(sc.player.seekBy, 5)
    elseif k == "up" or k == "arrowup" or k == "+" or k == "=" then
      adjustVolume(0.1)
    elseif k == "down" or k == "arrowdown" or k == "-" or k == "_" then
      adjustVolume(-0.1)
    elseif k == "n" then
      stepPlaylist(1)
    elseif k == "p" then
      stepPlaylist(-1)
    elseif k == "b" or k == "esc" or k == "escape" or k == "backspace" then
      exitWatch(nil)
    elseif k == "q" then
      pcall(sc.player.stop)
      S.toast = "Stopped"
      redrawWatchInfo()
    elseif k == "m" then
      cycleAudioMode()
    elseif k == "[" or k == "]" then
      local base = (S.audioDelay < 0) and 0.2 or S.audioDelay
      setDelay(math.max(0, base + ((k == "]") and 0.1 or -0.1)))
    elseif k == "a" then
      setDelay(-1)
    elseif k == "o" and S.current then
      YT.play(S.current.id)
    end
  end
end

-- ============================================================================
-- Lifecycle
-- ============================================================================
function onLoad()
  pcall(display.enableTouchScreen, true)
  loadHome()
end

function onPowerLoss()
  cancelFeedReq()
  cancelWatchReqs()
  pcall(sc.player.stop)
end

function onDestroy()
  cancelFeedReq()
  cancelWatchReqs()
  pcall(sc.player.stop)
end

function onUpdate()
  S.tick = S.tick + 1
  handleTouch()

  if keyboard then
    local ok, pressed = pcall(keyboard.isPressed)
    if ok and pressed == true then
      local okK, key = pcall(keyboard.getLatestKeystroke)
      if okK and key and key ~= "" and key ~= S.lastKey then
        S.lastKey = key
        handleKey(key)
      end
    else
      S.lastKey = nil
    end
  end

  if S.view == "watch" then
    -- Poll playback state at ~3-4 Hz and redraw ONLY the controls bar region
    if S.tick % 10 == 0 then
      local ok, st = pcall(sc.player.getState)
      if ok and type(st) == "table" then
        S.lastState = st
        local ckey = tostring(st.status) .. "|" .. tostring(st.paused) .. "|"
          .. tostring(math.floor(st.pos or 0)) .. "|" .. tostring(math.floor(st.dur or 0))
          .. "|" .. tostring(math.floor(S.volume * 100 + 0.5))
        if ckey ~= S.lastCtrlKey then
          S.lastCtrlKey = ckey
          redrawWatchControls()
        end
      end
    end
  elseif S.tick % 120 == 0 then
    redrawHome()
  end
end
