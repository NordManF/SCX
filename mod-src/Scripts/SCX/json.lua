-- =====================================================================
-- json_lite.lua - minimal self-contained JSON codec for SC-Bridge.
--
-- Dofile'd by Bridge.lua / tests. Returns { encode = fn, decode = fn }.
-- Lua 5.1 / LuaJIT compatible, no dependencies, no metatables.
--
-- Conventions (SC-Bridge):
--   * Table with consecutive integer keys 1..n (n >= 1) -> JSON array.
--     Empty table -> {} (object). {1,2,a=3} -> object (not an array).
--   * Other tables -> JSON object. Keys are strings; numeric keys are
--     stringified. Object members are emitted in single-pass pairs() order.
--   * Strings pass through as UTF-8 bytes; chars < 0x20, " and \ escaped.
--   * decode: "null" -> nil (object key absent / array hole);
--     \uXXXX -> UTF-8 (surrogate pairs combined); numbers via byte/tonumber.
--   * Nesting depth capped at 64 both ways (cycle / stack guard).
--   * nan/inf cannot be encoded (error) - they have no JSON form.
-- =====================================================================

local type = type
local pairs = pairs
local next = next
local error = error
local tostring = tostring
local tonumber = tonumber
local math_floor = math.floor
local math_abs = math.abs
local math_huge = math.huge
local string_byte = string.byte
local string_char = string.char
local string_sub = string.sub
local string_find = string.find
local string_gsub = string.gsub
local string_format = string.format
local table_concat = table.concat

local M = {}

local MAX_DEPTH = 64

-- ------------------------------------------------------------ encode

-- Escape map for bytes < 0x20 plus " and \.
local ESC_PATTERN = '[%z\001-\031"\\]'
local ESC_CHAR = {
  ['"']  = '\\"',
  ['\\'] = '\\\\',
  ['\b'] = '\\b',
  ['\f'] = '\\f',
  ['\n'] = '\\n',
  ['\r'] = '\\r',
  ['\t'] = '\\t',
}
for i = 0, 31 do
  local c = string_char(i)
  if not ESC_CHAR[c] then
    ESC_CHAR[c] = string_format("\\u%04x", i)
  end
end

local function num_to_string(n)
  if n ~= n or n == math_huge or n == -math_huge then
    error("json: cannot encode " .. tostring(n), 0)
  end
  local f = math_floor(n)
  if f == n then
    if n == 0 then return "0" end
    if n > -1e14 and n < 1e14 then
      return tostring(n)
    end
    if math_abs(n) < 1e15 then
      return string_format("%d", f)
    end
  end
  return string_format("%.14g", n)  -- may use exponent form; valid JSON
end

local function quote(s)
  if s == "" then return '""' end
  if not string_find(s, ESC_PATTERN) then
    return '"' .. s .. '"'
  end
  return '"' .. string_gsub(s, ESC_PATTERN, ESC_CHAR) .. '"'
end

local encode_value  -- forward declaration (mutual recursion with encode_table)

local function encode_table(t, depth, buf, bi)
  if depth > MAX_DEPTH then error("json: nesting too deep", 0) end
  local n = #t
  if n == 0 then
    if next(t) == nil then
      bi = bi + 1
      buf[bi] = "{}"
      return bi
    end
  else
    local is_array = true
    for k in pairs(t) do
      if type(k) ~= "number" or k < 1 or k > n or k ~= math_floor(k) then
        is_array = false
        break
      end
    end
    if is_array then
      bi = bi + 1
      buf[bi] = "["
      local next_depth = depth + 1
      bi = encode_value(t[1], next_depth, buf, bi)
      for i = 2, n do
        bi = bi + 1
        buf[bi] = ","
        bi = encode_value(t[i], next_depth, buf, bi)
      end
      bi = bi + 1
      buf[bi] = "]"
      return bi
    end
  end
  -- object: single-pass assembly into shared buffer
  bi = bi + 1
  buf[bi] = "{"
  local next_depth = depth + 1
  local first = true
  for k, v in pairs(t) do
    local tk = type(k)
    local ks
    if tk == "string" then
      if string_find(k, ESC_PATTERN) then
        ks = string_gsub(k, ESC_PATTERN, ESC_CHAR)
      else
        ks = k
      end
    elseif tk == "number" then
      ks = num_to_string(k)
    else
      error("json: invalid table key type " .. tk, 0)
    end
    if first then
      first = false
      buf[bi + 1] = '"'
    else
      buf[bi + 1] = ',"'
    end
    buf[bi + 2] = ks
    buf[bi + 3] = '":'
    bi = encode_value(v, next_depth, buf, bi + 3)
  end
  bi = bi + 1
  buf[bi] = "}"
  return bi
end

encode_value = function(v, depth, buf, bi)
  if depth > MAX_DEPTH then error("json: nesting too deep", 0) end
  local t = type(v)
  if t == "number" then
    bi = bi + 1
    buf[bi] = num_to_string(v)
    return bi
  elseif t == "string" then
    if v == "" then
      bi = bi + 1
      buf[bi] = '""'
      return bi
    end
    buf[bi + 1] = '"'
    if string_find(v, ESC_PATTERN) then
      buf[bi + 2] = string_gsub(v, ESC_PATTERN, ESC_CHAR)
    else
      buf[bi + 2] = v
    end
    buf[bi + 3] = '"'
    return bi + 3
  elseif t == "table" then
    return encode_table(v, depth, buf, bi)
  elseif t == "boolean" then
    bi = bi + 1
    buf[bi] = v and "true" or "false"
    return bi
  elseif t == "nil" then
    bi = bi + 1
    buf[bi] = "null"
    return bi
  end
  error("json: cannot encode type " .. t, 0)
end

function M.encode(v)
  local t = type(v)
  if t == "table" then
    local buf = {}
    encode_table(v, 0, buf, 0)
    return table_concat(buf)
  elseif t == "string" then
    return quote(v)
  elseif t == "number" then
    return num_to_string(v)
  elseif t == "boolean" then
    return v and "true" or "false"
  elseif t == "nil" then
    return "null"
  end
  error("json: cannot encode type " .. t, 0)
end

-- ------------------------------------------------------------ decode

local UNESC = {
  [string_byte('"')]  = '"',
  [string_byte("\\")] = "\\",
  [string_byte("/")]  = "/",
  [string_byte("b")]  = "\b",
  [string_byte("f")]  = "\f",
  [string_byte("n")]  = "\n",
  [string_byte("r")]  = "\r",
  [string_byte("t")]  = "\t",
}

local HEX = {}
for i = 0, 9 do
  HEX[48 + i] = i
end
for i = 0, 5 do
  HEX[65 + i] = 10 + i
  HEX[97 + i] = 10 + i
end

local function fail(msg, pos)
  error("json: " .. msg .. " at position " .. pos, 0)
end

local function skip_ws(s, pos)
  local b = string_byte(s, pos)
  if not b or b > 32 then return pos, b end
  while b == 32 or b == 9 or b == 10 or b == 13 do
    pos = pos + 1
    b = string_byte(s, pos)
  end
  return pos, b
end

local function utf8_char(cp)
  if cp < 0x80 then
    return string_char(cp)
  elseif cp < 0x800 then
    return string_char(0xC0 + math_floor(cp / 64),
                       0x80 + cp % 64)
  elseif cp < 0x10000 then
    return string_char(0xE0 + math_floor(cp / 4096),
                       0x80 + math_floor(cp / 64) % 64,
                       0x80 + cp % 64)
  else
    return string_char(0xF0 + math_floor(cp / 262144),
                       0x80 + math_floor(cp / 4096) % 64,
                       0x80 + math_floor(cp / 64) % 64,
                       0x80 + cp % 64)
  end
end

local function parse_hex4(s, p)
  local b1, b2, b3, b4 = string_byte(s, p, p + 3)
  if not b4 then return nil end
  local h1, h2, h3, h4 = HEX[b1], HEX[b2], HEX[b3], HEX[b4]
  if not (h1 and h2 and h3 and h4) then return nil end
  return h1 * 4096 + h2 * 256 + h3 * 16 + h4
end

local function parse_string(s, pos, n)
  local start = pos + 1  -- skip opening quote
  local p = start
  local b = string_byte(s, p)
  -- Fast path: unescaped string (no intermediate table / concat)
  while b and b ~= 34 and b ~= 92 do
    p = p + 1
    b = string_byte(s, p)
  end
  if b == 34 then
    return string_sub(s, start, p - 1), p + 1
  end
  if not b then
    fail("unterminated string", n + 1)
  end
  -- Escape path: b == 92 ('\') at index p
  local out = {}
  local oi = 0
  local last = start
  pos = p
  while true do
    while b and b ~= 34 and b ~= 92 do
      pos = pos + 1
      b = string_byte(s, pos)
    end
    if b == 34 then
      if pos > last then
        oi = oi + 1
        out[oi] = string_sub(s, last, pos - 1)
      end
      return table_concat(out), pos + 1
    elseif b == 92 then
      if pos > last then
        oi = oi + 1
        out[oi] = string_sub(s, last, pos - 1)
      end
      local eb = string_byte(s, pos + 1)
      local rep = UNESC[eb]
      if rep then
        oi = oi + 1
        out[oi] = rep
        pos = pos + 2
        last = pos
      elseif eb == 117 then  -- 'u'
        local cp = parse_hex4(s, pos + 2)
        if not cp then fail("bad \\u escape", pos) end
        pos = pos + 6
        if cp >= 0xD800 and cp <= 0xDBFF
           and string_byte(s, pos) == 92 and string_byte(s, pos + 1) == 117 then
          local cp2 = parse_hex4(s, pos + 2)
          if cp2 and cp2 >= 0xDC00 and cp2 <= 0xDFFF then
            cp = 0x10000 + (cp - 0xD800) * 0x400 + (cp2 - 0xDC00)
            pos = pos + 6
          end
        end
        oi = oi + 1
        out[oi] = utf8_char(cp)
        last = pos
      else
        fail("invalid escape", pos)
      end
    else
      fail("unterminated string", n + 1)
    end
    b = string_byte(s, pos)
  end
end

local function parse_number(s, pos, b)
  local start = pos
  local neg = false
  if b == 45 then  -- '-'
    neg = true
    pos = pos + 1
    b = string_byte(s, pos)
  end
  local int_start = pos
  local val = 0
  while b and b >= 48 and b <= 57 do
    val = val * 10 + (b - 48)
    pos = pos + 1
    b = string_byte(s, pos)
  end
  local int_digits = pos - int_start
  if int_digits == 0 then fail("invalid number", pos) end
  if b ~= 46 and b ~= 101 and b ~= 69 then  -- not '.', 'e', 'E'
    if int_digits <= 15 then
      return neg and -val or val, pos
    end
    local num = tonumber(string_sub(s, start, pos - 1))
    if not num then fail("invalid number", pos) end
    return num, pos
  end
  if b == 46 then  -- '.'
    pos = pos + 1
    b = string_byte(s, pos)
    local frac_start = pos
    while b and b >= 48 and b <= 57 do
      pos = pos + 1
      b = string_byte(s, pos)
    end
    if pos == frac_start then fail("invalid number", pos) end
  end
  if b == 101 or b == 69 then  -- 'e' or 'E'
    local save = pos
    pos = pos + 1
    b = string_byte(s, pos)
    if b == 43 or b == 45 then  -- '+' or '-'
      pos = pos + 1
      b = string_byte(s, pos)
    end
    local exp_start = pos
    while b and b >= 48 and b <= 57 do
      pos = pos + 1
      b = string_byte(s, pos)
    end
    if pos == exp_start then pos = save end  -- not an exponent after all
  end
  local num = tonumber(string_sub(s, start, pos - 1))
  if not num then fail("invalid number", pos) end
  return num, pos
end

local parse_value  -- forward (mutual recursion)

local function parse_object(s, pos, n, depth)
  local t = {}
  local b
  pos, b = skip_ws(s, pos + 1)  -- skip '{'
  if b == 125 then return t, pos + 1 end  -- '}'
  while true do
    if b ~= 34 then fail("expected string key", pos) end  -- '"'
    local key
    key, pos = parse_string(s, pos, n)
    pos, b = skip_ws(s, pos)
    if b ~= 58 then fail("expected ':'", pos) end  -- ':'
    local v
    v, pos = parse_value(s, pos + 1, n, depth)
    t[key] = v  -- v == nil (JSON null) -> key absent
    pos, b = skip_ws(s, pos)
    if b == 44 then  -- ','
      pos, b = skip_ws(s, pos + 1)
    elseif b == 125 then  -- '}'
      return t, pos + 1
    else
      fail("expected ',' or '}'", pos)
    end
  end
end

local function parse_array(s, pos, n, depth)
  local t = {}
  local idx = 0
  local b
  pos, b = skip_ws(s, pos + 1)  -- skip '['
  if b == 93 then return t, pos + 1 end  -- ']'
  while true do
    local v
    v, pos = parse_value(s, pos, n, depth)
    idx = idx + 1
    t[idx] = v  -- v == nil (JSON null) -> hole
    pos, b = skip_ws(s, pos)
    if b == 44 then  -- ','
      pos = pos + 1
    elseif b == 93 then  -- ']'
      return t, pos + 1
    else
      fail("expected ',' or ']'", pos)
    end
  end
end

parse_value = function(s, pos, n, depth)
  if depth > MAX_DEPTH then fail("nesting too deep", pos) end
  local b
  pos, b = skip_ws(s, pos)
  if not b then fail("unexpected end of input", pos) end
  if b == 34 then  -- '"'
    return parse_string(s, pos, n)
  elseif (b >= 48 and b <= 57) or b == 45 then  -- '0'-'9' or '-'
    return parse_number(s, pos, b)
  elseif b == 123 then  -- '{'
    return parse_object(s, pos, n, depth + 1)
  elseif b == 91 then  -- '['
    return parse_array(s, pos, n, depth + 1)
  elseif b == 116 then  -- 't'
    local b1, b2, b3 = string_byte(s, pos + 1, pos + 3)
    if b1 ~= 114 or b2 ~= 117 or b3 ~= 101 then fail("invalid literal", pos) end
    return true, pos + 4
  elseif b == 102 then  -- 'f'
    local b1, b2, b3, b4 = string_byte(s, pos + 1, pos + 4)
    if b1 ~= 97 or b2 ~= 108 or b3 ~= 115 or b4 ~= 101 then fail("invalid literal", pos) end
    return false, pos + 5
  elseif b == 110 then  -- 'n'
    local b1, b2, b3 = string_byte(s, pos + 1, pos + 3)
    if b1 ~= 117 or b2 ~= 108 or b3 ~= 108 then fail("invalid literal", pos) end
    return nil, pos + 4
  else
    fail("invalid number", pos)
  end
end

function M.decode(s)
  if type(s) ~= "string" then error("json: decode expects a string", 0) end
  local n = #s
  local v, pos = parse_value(s, 1, n, 0)
  pos = skip_ws(s, pos)
  if pos <= n then fail("trailing data", pos) end
  return v
end

SCX_JSON_MODULE = M
return M