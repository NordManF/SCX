-- ============================================================================
-- SCX YouTube library (for SC-OS Browser / any script)
--
-- Depends on SCX host extras (already in scx-host):
--   sc.http.get(url, cb[, timeout])   async HTTP(S) GET (binary-safe body)
--   sc.player.play(...)               built-in media player (video + Speaker)
--   sc.openUrl(url)                   open URL in the PC default browser
--   display.drawJpeg(x,y,w,h,bytes)   draw a JPEG from raw bytes
--
-- Layering: this is the YouTube-specific layer. For other tasks SC-OS can
-- use the independent libraries `https.lua` (generic HTTP(S) client) and
-- `player.lua` (generic media player) without pulling in YouTube code.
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
-- the display (full screen or sub-rectangle at 30 fps). opts are passed to
-- sc.player.play: { display=, speaker=, x=1, y=1, w=, h=, volume=0..1,
-- audio="speaker"|"pc"|"net"|"both"|"none", audioDelay=seconds }.
-- Control playback with sc.player.pause/resume/togglePause/isPaused/seek/seekBy,
-- setVolume/getVolume, getPosition/getDuration/getState, setAudioDelay and stop.
-- audio="net" plays real audio (attenuated by distance from the display and
-- scaled by volume) on this PC and streams it to all multiplayer clients.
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

return YT
