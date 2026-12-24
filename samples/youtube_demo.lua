-- ============================================================================
-- SCX HTTP DEMO: open YouTube with sc.http.get
-- Paste into a Computer's /Main.lua (Display required, Keyboard optional).
-- Keys 1 / 2 / 3 switch URLs:
--   1 = https://www.youtube.com/
--   2 = https://www.youtube.com/feed/trending
--   3 = https://example.com/
-- Shows the HTTP status, page size, <title> and a plain-text snippet/links.
-- NOTE: this is a raw HTTP(S) fetch, not a browser engine: HTML/CSS/JS is
-- not rendered, only the response is shown.
-- ============================================================================

local display = sc.getDisplays()[1]
assert(display, "Connect a Display")
local W, H = display.getDimensions()
local keyboard = sc.getKeyboards()[1]

local URLS = {
  "https://www.youtube.com/",
  "https://www.youtube.com/feed/trending",
  "https://example.com/",
}
local urlIndex = 1

local state = {
  url = URLS[1],
  loading = true,
  status = nil,
  size = nil,
  title = nil,
  snippet = nil,
  error = nil,
  elapsed = 0,
}
local tick = 0
local lastKey = nil
local requestId = nil

local function stripHtml(s)
  local out = s:gsub("<script[^>]*>.-</script>", " ")
  out = out:gsub("<style[^>]*>.-</style>", " ")
  out = out:gsub("<[^>]+>", " ")
  out = out:gsub("&nbsp;", " "):gsub("&amp;", "&"):gsub("&lt;", "<"):gsub("&gt;", ">"):gsub("&quot;", '"')
  -- Bitmap fonts (Lexis) are ASCII-only: replace non-printable/non-ASCII
  -- characters with spaces so the snippet stays readable instead of boxes.
  out = out:gsub("[^\32-\126]", " ")
  out = out:gsub("%s+", " ")
  return out
end

local function extractTitle(html)
  local t = html:match("<title[^>]*>(.-)</title>")
  if t then return stripHtml(t) end
  return nil
end

local function redraw()
  display.clear("101010")
  display.drawFilledRect(1, 1, W, 18, "cc0000")
  display.drawText(4, 5, "SCX HTTP  —  " .. state.url, "ffffff", "Lexis", W - 8, false)

  local y = 24
  if state.loading then
    display.drawText(4, y, "Loading...", "ffff00", "Lexis", W - 8, false)
    y = y + 12
  elseif state.error then
    display.drawText(4, y, "Error: " .. tostring(state.error), "ff6060", "Lexis", W - 8, true)
  else
    display.drawText(4, y, "HTTP " .. tostring(state.status) .. "   " .. tostring(state.size) .. " bytes   " .. string.format("%.2f s", state.elapsed or 0), "7dff9b", "Lexis", W - 8, false)
    y = y + 12
    if state.title then
      display.drawText(4, y, "Title: " .. state.title, "ffffff", "Lexis", W - 8, true)
      y = y + 14
    end
    if state.snippet then
      display.drawText(4, y, state.snippet, "cfd6e6", "Lexis", W - 8, true)
    end
  end

  local foot = tick .. " | 1=YT  2=Trending  3=Example"
  if keyboard and keyboard.isPressed() then
    local k = keyboard.getLatestKeystroke()
    foot = "key: " .. tostring(k) .. " | " .. foot
  end
  display.drawText(4, H - 12, foot, "8a8f99", "Lexis", W - 8, false)
  display.update()
end

local function fetch(idx)
  urlIndex = ((idx - 1) % #URLS) + 1
  state.url = URLS[urlIndex]
  state.loading = true
  state.status = nil
  state.size = nil
  state.title = nil
  state.snippet = nil
  state.error = nil
  state.elapsed = sc.perf.cpu_ms()
  redraw()
  requestId = sc.http.get(state.url, function(ok, status, body)
    state.loading = false
    state.elapsed = (sc.perf.cpu_ms() - state.elapsed) / 1000
    if ok then
      state.status = status
      state.size = #body
      state.title = extractTitle(body)
      local text = stripHtml(body)
      -- JS-rendered sites (YouTube) keep everything inside <script>, so the
      -- visible text is tiny; fall back to the meta description and links.
      if #text < 80 then
        local links, seen = {}, {}
        for href in body:gmatch('href="(.-)"') do
          local h = stripHtml(href)
          if not seen[h] and not h:match("%.css") and not h:match("%.js") and not h:match("%.png") then
            seen[h] = true
            if #h <= 42 then links[#links + 1] = h end
            if #links >= 6 then break end
          end
        end
        if #links > 0 then text = "Links: " .. table.concat(links, " | ") end
      end
      local charsPerLine = math.max(8, math.floor((W - 8) / 6))
      local maxLines = math.max(1, math.floor((H - 110) / 9))
      local limit = charsPerLine * maxLines
      if #text > limit then text = text:sub(1, limit) end
      state.snippet = text
    else
      state.status = status
      state.error = tostring(body)
    end
    redraw()
  end, 20000)
end

function onLoad()
  fetch(1)
end

function onUpdate()
  tick = tick + 1
  if keyboard then
    local ok, pressed = pcall(keyboard.isPressed)
    if ok and pressed == true then
      local okK, key = pcall(keyboard.getLatestKeystroke)
      if okK and key and key ~= "" and key ~= lastKey then
        lastKey = key
        if key == "1" then fetch(1)
        elseif key == "2" then fetch(2)
        elseif key == "3" then fetch(3)
        elseif key == "r" then fetch(urlIndex)
        else
          redraw()
        end
      end
    else
      lastKey = nil
    end
  end
  if tick % 30 == 0 then
    redraw()
  end
end
