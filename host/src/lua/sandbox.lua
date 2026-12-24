-- SCX sandbox builder.
-- Executed once per computer instance in a fresh LuaJIT state.
-- Globals provided by Rust before execution:
--   SCX_HOST      : table of host callbacks (rpc, log, chat, alert, file, display_*)
--   SCX_COMPONENTS: plain table { Displays = {...}, Terminals = {...}, ... }
--   SCX_FLAGS     : plain table { safe = true/false }
-- Returns a fresh environment table for the user's script.

local HOST = SCX_HOST
local COMPONENTS = SCX_COMPONENTS or {}
local FLAGS = SCX_FLAGS or {}

-- Private references (never exposed to user code)
local _string = string
local _table = table
local _math = math
local _os = os
local _coroutine = coroutine
local _bit = bit
local _debug = debug
local _loadstring = loadstring
local _setfenv = setfenv
local _getfenv = getfenv
local _rawget = rawget
local _rawset = rawset
local _rawlen = rawlen or function(t) return #t end
local _rawequal = rawequal
local _setmetatable = setmetatable
local _getmetatable = getmetatable
local _tostring = tostring
local _tonumber = tonumber
local _type = type
local _pairs = pairs
local _ipairs = ipairs
local _next = next
local _pcall = pcall
local _xpcall = xpcall
local _select = select
local _unpack = unpack
local _error = error
local _assert = assert
local _string_format = string.format
local _string_sub = string.sub
local _string_gsub = string.gsub
local _string_match = string.match
local _string_gmatch = string.gmatch
local _string_find = string.find
local _string_byte = string.byte
local _string_char = string.char
local _table_insert = table.insert
local _table_remove = table.remove
local _table_sort = table.sort
local _table_concat = table.concat
local _table_maxn = table.maxn

-- ---------------------------------------------------------------- helpers

local function deep_copy(v, seen)
    if _type(v) ~= "table" then return v end
    seen = seen or {}
    if seen[v] then return seen[v] end
    local out = {}
    seen[v] = out
    for k, val in _pairs(v) do
        out[deep_copy(k, seen)] = deep_copy(val, seen)
    end
    return out
end

-- ScrapComputers-like toString
local function sc_tostring(v)
    local tv = _type(v)
    if tv == "string" then return v end
    if tv == "number" or tv == "boolean" or tv == "nil" then return _tostring(v) end
    local mt = _getmetatable(v)
    if mt and mt.__tostring then
        local ok, res = _pcall(mt.__tostring, v)
        if ok then return _tostring(res) end
    end
    if tv == "table" then
        -- Color / Vec3 userdata-style proxies
        if v.__sc_type == "Color" then
            return _string_format("Color(%s, %s, %s, %s)", _tostring(v.r), _tostring(v.g), _tostring(v.b), _tostring(v.a))
        elseif v.__sc_type == "Vec3" then
            return _string_format("Vec3(%s, %s, %s)", _tostring(v.x), _tostring(v.y), _tostring(v.z))
        end
    end
    return _tostring(v)
end

local function arg_error(fname, idx, expected, got)
    _error(_string_format("bad argument #%d to '%s' (%s expected, got %s)", idx, fname, expected, got or _type(got)), 3)
end

-- ---------------------------------------------------------------- Color / Vec3

local ColorMT = {}
ColorMT.__index = ColorMT
function ColorMT:__tostring()
    return _string_format("Color(%s, %s, %s, %s)", self.r, self.g, self.b, self.a)
end
local function new_color(r, g, b, a)
    if _type(r) == "string" then
        local hex = _string_gsub(r, "#", "")
        local rr = _tonumber(_string_sub(hex, 1, 2), 16) or 0
        local gg = _tonumber(_string_sub(hex, 3, 4), 16) or 0
        local bb = _tonumber(_string_sub(hex, 5, 6), 16) or 0
        local aa = 255
        if #hex >= 8 then aa = _tonumber(_string_sub(hex, 7, 8), 16) or 255 end
        return _setmetatable({
            __sc_type = "Color",
            r = rr / 255, g = gg / 255, b = bb / 255, a = aa / 255,
        }, ColorMT)
    end
    return _setmetatable({ __sc_type = "Color", r = r or 0, g = g or 0, b = b or 0, a = a == nil and 1 or a }, ColorMT)
end

local function cclamp(v)
    if v < 0 then return 0 elseif v > 1 then return 1 else return v end
end

function ColorMT.__add(a, b)
    if _type(b) == "number" then
        return new_color(cclamp(a.r + b), cclamp(a.g + b), cclamp(a.b + b), a.a)
    end
    return new_color(cclamp(a.r + b.r), cclamp(a.g + b.g), cclamp(a.b + b.b), a.a)
end
function ColorMT.__sub(a, b)
    if _type(b) == "number" then
        return new_color(cclamp(a.r - b), cclamp(a.g - b), cclamp(a.b - b), a.a)
    end
    return new_color(cclamp(a.r - b.r), cclamp(a.g - b.g), cclamp(a.b - b.b), a.a)
end
function ColorMT.__mul(a, b)
    if _type(b) == "number" then
        return new_color(cclamp(a.r * b), cclamp(a.g * b), cclamp(a.b * b), a.a)
    elseif _type(a) == "number" then
        return new_color(cclamp(b.r * a), cclamp(b.g * a), cclamp(b.b * a), b.a)
    end
    return new_color(cclamp(a.r * b.r), cclamp(a.g * b.g), cclamp(a.b * b.b), a.a)
end
function ColorMT.__div(a, b)
    if _type(b) == "number" then
        if b == 0 then return new_color(0, 0, 0, a.a) end
        return new_color(cclamp(a.r / b), cclamp(a.g / b), cclamp(a.b / b), a.a)
    end
    local function d(x, y) if y == 0 then return 0 end return cclamp(x / y) end
    return new_color(d(a.r, b.r), d(a.g, b.g), d(a.b, b.b), a.a)
end
function ColorMT.__unm(a)
    return new_color(cclamp(-a.r), cclamp(-a.g), cclamp(-a.b), a.a)
end

local Vec3MT = {}
Vec3MT.__index = Vec3MT
local function new_vec3(x, y, z)
    return _setmetatable({ __sc_type = "Vec3", x = x or 0, y = y or 0, z = z or 0 }, Vec3MT)
end
function Vec3MT.__add(a, b) return new_vec3(a.x + b.x, a.y + b.y, a.z + b.z) end
function Vec3MT.__sub(a, b) return new_vec3(a.x - b.x, a.y - b.y, a.z - b.z) end
function Vec3MT.__mul(a, b)
    if _type(b) == "number" then return new_vec3(a.x * b, a.y * b, a.z * b) end
    if _type(a) == "number" then return new_vec3(b.x * a, b.y * a, b.z * a) end
    return new_vec3(a.x * b.x, a.y * b.y, a.z * b.z)
end
function Vec3MT.__div(a, b)
    if _type(b) == "number" then
        if b == 0 then return new_vec3(0, 0, 0) end
        return new_vec3(a.x / b, a.y / b, a.z / b)
    end
    local function d(x, y) if y == 0 then return 0 end return x / y end
    return new_vec3(d(a.x, b.x), d(a.y, b.y), d(a.z, b.z))
end
function Vec3MT.__unm(a) return new_vec3(-a.x, -a.y, -a.z) end
function Vec3MT:length() return _math.sqrt(self.x * self.x + self.y * self.y + self.z * self.z) end
function Vec3MT:normalize()
    local l = self:length()
    if l == 0 then return new_vec3(0, 0, 0) end
    return new_vec3(self.x / l, self.y / l, self.z / l)
end
function Vec3MT:safeNormalize(fallback)
    local l = self:length()
    if l == 0 then
        if fallback ~= nil then return fallback end
        return new_vec3(0, 0, 0)
    end
    return new_vec3(self.x / l, self.y / l, self.z / l)
end
function Vec3MT:dot(o) return self.x * o.x + self.y * o.y + self.z * o.z end
function Vec3MT:cross(o)
    return new_vec3(
        self.y * o.z - self.z * o.y,
        self.z * o.x - self.x * o.z,
        self.x * o.y - self.y * o.x)
end
function Vec3MT:rotateX(a)
    local c, sn = _math.cos(a), _math.sin(a)
    return new_vec3(self.x, self.y * c - self.z * sn, self.y * sn + self.z * c)
end
function Vec3MT:rotateY(a)
    local c, sn = _math.cos(a), _math.sin(a)
    return new_vec3(self.x * c + self.z * sn, self.y, -self.x * sn + self.z * c)
end
function Vec3MT:rotateZ(a)
    local c, sn = _math.cos(a), _math.sin(a)
    return new_vec3(self.x * c - self.y * sn, self.x * sn + self.y * c, self.z)
end
function Vec3MT:lerp(o, t)
    return new_vec3(self.x + (o.x - self.x) * t, self.y + (o.y - self.y) * t, self.z + (o.z - self.z) * t)
end
function Vec3MT:__tostring() return _string_format("Vec3(%s, %s, %s)", self.x, self.y, self.z) end

-- ---------------------------------------------------------------- Uuid
local UuidMT = {}
UuidMT.__index = UuidMT
local function new_uuid(v)
    if _type(v) == "table" and v.__sc_type == "Uuid" then return v end
    local s = v
    if s == nil then
        -- random v4-ish uuid
        local function hex(n)
            local out = {}
            for i = 1, n do out[i] = _string_format("%x", _math.random(0, 15)) end
            return _table.concat(out)
        end
        s = hex(8) .. "-" .. hex(4) .. "-4" .. hex(3) .. "-a" .. hex(3) .. "-" .. hex(12)
    else
        s = _tostring(s)
    end
    return _setmetatable({ __sc_type = "Uuid", value = s }, UuidMT)
end
function UuidMT:isNil()
    return self.value == "00000000-0000-0000-0000-000000000000" or self.value == ""
end
function UuidMT:__tostring() return self.value end
function UuidMT:__eq(o)
    return _type(o) == "table" and o.__sc_type == "Uuid" and self.value == o.value
end
local function make_uuid_table()
    return {
        new = function(v) return new_uuid(v) end,
        getNil = function() return new_uuid("00000000-0000-0000-0000-000000000000") end,
        zero = function() return new_uuid("00000000-0000-0000-0000-000000000000") end,
        generateRandom = function() return new_uuid(nil) end,
        generateNamed = function(ns, name)
            -- deterministic pseudo-uuid from namespace + name
            local base = _tostring(ns) .. ":" .. _tostring(name)
            local h = 0
            for i = 1, #base do h = (h * 31 + _string_byte(base, i)) % 4294967296 end
            local function part(n, x)
                local out = {}
                for i = 1, n do
                    out[n - i + 1] = _string_format("%x", x % 16)
                    x = _math.floor(x / 16)
                end
                return _table.concat(out)
            end
            local a, b = h, (h * 2654435761) % 4294967296
            return new_uuid(part(8, a) .. "-" .. part(4, a) .. "-4" .. part(3, b) .. "-a" .. part(3, a) .. "-" .. part(8, b) .. part(4, b))
        end,
    }
end

-- ---------------------------------------------------------------- sm.noise
local function _nhash(ix, iy, iz, seed)
    local n = _math.sin(ix * 127.1 + iy * 311.7 + iz * 74.7 + seed * 0.137) * 43758.5453
    return n - _math.floor(n)
end
local function _nsmooth(t) return t * t * (3 - 2 * t) end
local function _nlerp(a, b, t) return a + (b - a) * _nsmooth(t) end
local function _noise2(x, y, seed)
    local ix = _math.floor(x)
    local iy = _math.floor(y)
    local fx = x - ix
    local fy = y - iy
    local a = _nhash(ix, iy, 0, seed)
    local b = _nhash(ix + 1, iy, 0, seed)
    local c = _nhash(ix, iy + 1, 0, seed)
    local d = _nhash(ix + 1, iy + 1, 0, seed)
    return _nlerp(_nlerp(a, b, fx), _nlerp(c, d, fx), fy)
end
local function _noise3(x, y, z, seed)
    local ix = _math.floor(x)
    local iy = _math.floor(y)
    local iz = _math.floor(z)
    local fx = x - ix
    local fy = y - iy
    local fz = z - iz
    local c000 = _nhash(ix, iy, iz, seed)
    local c100 = _nhash(ix + 1, iy, iz, seed)
    local c010 = _nhash(ix, iy + 1, iz, seed)
    local c110 = _nhash(ix + 1, iy + 1, iz, seed)
    local c001 = _nhash(ix, iy, iz + 1, seed)
    local c101 = _nhash(ix + 1, iy, iz + 1, seed)
    local c011 = _nhash(ix, iy + 1, iz + 1, seed)
    local c111 = _nhash(ix + 1, iy + 1, iz + 1, seed)
    local a = _nlerp(_nlerp(c000, c100, fx), _nlerp(c010, c110, fx), fy)
    local b = _nlerp(_nlerp(c001, c101, fx), _nlerp(c011, c111, fx), fy)
    return _nlerp(a, b, fz)
end
local function sm_noise2d(x, y, seed)
    return _noise2((x or 0) / 64, (y or 0) / 64, seed or 0)
end
local function sm_noise3d(x, y, z, seed)
    return _noise3((x or 0) / 64, (y or 0) / 64, (z or 0) / 64, seed or 0)
end
local function sm_octave_noise2d(x, y, frequency, seed)
    frequency = frequency or 1
    seed = seed or 0
    local sx = (x or 0) * frequency / 256
    local sy = (y or 0) * frequency / 256
    local sum, amp, norm = 0, 1, 0
    for i = 0, 4 do
        local f = 2 ^ i
        sum = sum + _noise2(sx * f, sy * f, seed + i * 17.13) * amp
        norm = norm + amp
        amp = amp * 0.5
    end
    return sum / norm
end
local function sm_octave_noise3d(x, y, z, frequency, seed)
    frequency = frequency or 1
    seed = seed or 0
    local sx = (x or 0) * frequency / 256
    local sy = (y or 0) * frequency / 256
    local sz = (z or 0) * frequency / 256
    local sum, amp, norm = 0, 1, 0
    for i = 0, 3 do
        local f = 2 ^ i
        sum = sum + _noise3(sx * f, sy * f, sz * f, seed + i * 17.13) * amp
        norm = norm + amp
        amp = amp * 0.5
    end
    return sum / norm
end

local make_handle_proxy

local function to_wire(v, seen)
    local tv = _type(v)
    if tv == "table" then
        if v.__sc_type == "Color" then
            return { ["$c"] = { v.r, v.g, v.b, v.a } }
        elseif v.__sc_type == "Vec3" then
            return { ["$v"] = { v.x, v.y, v.z } }
        elseif v.__sc_type == "Quat" then
            return { ["$q"] = { v.x, v.y, v.z, v.w } }
        elseif v.__sc_type == "Uuid" then
            return { ["$u"] = v.value }
        end
        if seen and seen[v] then _error("Cannot serialize cyclic table") end
        seen = seen or {}
        seen[v] = true
        local out = {}
        for k, val in _pairs(v) do
            out[to_wire(k, seen)] = to_wire(val, seen)
        end
        seen[v] = nil
        return out
    end
    return v
end

local function from_wire(v, env_ref)
    if _type(v) ~= "table" then return v end
    if v["$c"] then
        local c = v["$c"]
        return new_color(c[1], c[2], c[3], c[4])
    end
    if v["$v"] then
        local p = v["$v"]
        return new_vec3(p[1], p[2], p[3])
    end
    if v["$q"] then
        local q = v["$q"]
        return { __sc_type = "Quat", x = q[1], y = q[2], z = q[3], w = q[4] }
    end
    if v["$u"] then
        return new_uuid(v["$u"])
    end
    if v["$h"] then
        return make_handle_proxy(v["$h"])
    end
    local out = {}
    for k, val in _pairs(v) do
        out[k] = from_wire(val)
    end
    return out
end

-- ---------------------------------------------------------------- class()

local function env_sc_utf8_char_at(s, i)
    local b = _string_byte(s, i)
    if not b then return "" end
    local len = 1
    if b >= 240 then len = 4 elseif b >= 224 then len = 3 elseif b >= 192 then len = 2 end
    return _string_sub(s, i, i + len - 1)
end

local function env_sc_utf8_len(s)
    local n, i = 0, 1
    while i <= #s do
        local ch = env_sc_utf8_char_at(s, i)
        n = n + 1
        i = i + #ch
    end
    return n
end

local function class()
    local c = {}
    c.__index = c
    _setmetatable(c, {
        __call = function(cls, ...)
            local self = _setmetatable({}, cls)
            return self
        end
    })
    return c
end

-- ---------------------------------------------------------------- filesystem / require

local module_cache = {}

local function normalize_path(base_dir, path)
    if path:sub(1, 1) ~= "/" then
        path = (base_dir or "/") .. "/" .. path
    end
    local parts = {}
    for part in _string_gmatch(path, "[^/]+") do
        if part == ".." then
            if #parts > 0 then _table_remove(parts) end
        elseif part ~= "." then
            _table_insert(parts, part)
        end
    end
    return "/" .. _table_concat(parts, "/")
end

local function format_error(err)
    local s = _tostring(err)
    -- LuaJIT: "/Main.lua:3: msg" or "@/Main.lua:3: msg"
    s = _string_gsub(s, "^@?(/[^:\n]-):(%d+):", '[path "%1"]:%2: ')
    -- traceback lines: "\t/path:line: in function"
    s = _string_gsub(s, "\n\t@?(/[^:\n]-):(%d+):", '\n\t[path "%1"]:%2:')
    s = _string_gsub(s, '[string "(.-)"]:(%d+):', '[path "%1"]:%2: ')
    return s
end

local env -- forward declaration

local function load_chunk(code, chunk_name, use_env)
    if _type(code) ~= "string" then return nil, "code must be a string" end
    if code:sub(1, 1) == "\27" or code:sub(1, 4) == "\27Lua" then
        -- bytecode not allowed in sandbox (safe env semantics)
        return nil, "Cannot execute bytecode in safe env!"
    end
    local chunk, err = _loadstring(code, "@" .. chunk_name)
    if not chunk then
        return nil, format_error(err)
    end
    if use_env then
        _setfenv(chunk, use_env)
    end
    return chunk
end

local function scx_require(path)
    if _type(path) ~= "string" then
        _error("bad argument #1 to 'require' (string expected, got " .. _type(path) .. ")", 2)
    end
    local info = _debug.getinfo(2, "S")
    local source = info and info.source or "@/"
    if source:sub(1, 1) == "@" or source:sub(1, 1) == "=" then source = source:sub(2) end
    local dir = _string_match(source, "^(.*)/[^/]+$")
    if not dir or dir == "" then dir = "/" end
    if dir:sub(1, 1) ~= "/" then dir = "/" .. dir end
    local abs = normalize_path(dir, path)

    if module_cache[abs] ~= nil then
        return module_cache[abs]
    end

    local src = HOST.file(abs)
    if not src then
        _error(_string_format('[path "%s"]:0: File "%s" does not exist!', abs, path), 2)
    end
    local chunk, lerr = load_chunk(src, abs, env)
    if not chunk then
        _error(lerr, 0)
    end
    local ok, result = _pcall(chunk)
    if not ok then
        _error(format_error(result), 0)
    end
    module_cache[abs] = result
    return result
end

-- ---------------------------------------------------------------- environment

local function build_env()
    local e = {}

    local function make_print()
        return function(...)
            local n = _select("#", ...)
            local parts = {}
            for i = 1, n do
                parts[i] = sc_tostring(_select(i, ...))
            end
            local message = _table_concat(parts, " ")
            message = _string_gsub(message, "\\n", "\n")
            message = _string_gsub(message, "\\t", "\t")
            HOST.chat(message)
        end
    end

    e.print = make_print()
    e.debug = function(...) e.print("[SC]:", ...) end

    e.alert = function(message, duration, player)
        if _type(message) ~= "string" then arg_error("alert", 1, "string", message) end
        if duration ~= nil and _type(duration) ~= "number" then arg_error("alert", 2, "number", duration) end
        if player ~= nil then
            _error("Cannot use Player argument in safe-env!", 2)
        end
        HOST.alert(message, duration or 5)
    end

    e.tostring = sc_tostring
    e.tonumber = _tonumber
    e.type = _type
    e.enumType = function(v) return _type(v) end

    e.string = {
        byte = _string.byte, char = _string.char, find = _string.find,
        format = _string.format, gmatch = _string.gmatch, gsub = _string.gsub,
        len = _string.len, lower = _string.lower, match = _string.match,
        rep = _string.rep, reverse = _string.reverse, sub = _string.sub,
        upper = _string.upper
    }
    e.table = {
        insert = _table.insert, maxn = _table.maxn, remove = _table.remove,
        sort = _table.sort, concat = _table.concat
    }
    e.math = {
        abs = _math.abs, acos = _math.acos, asin = _math.asin, atan = _math.atan,
        atan2 = _math.atan2, ceil = _math.ceil, cos = _math.cos, cosh = _math.cosh,
        deg = _math.deg, exp = _math.exp, floor = _math.floor, fmod = _math.fmod,
        frexp = _math.frexp, huge = _math.huge, ldexp = _math.ldexp, log = _math.log,
        log10 = _math.log10, max = _math.max, min = _math.min, modf = _math.modf,
        pi = _math.pi, pow = _math.pow, rad = _math.rad, random = _math.random,
        sin = _math.sin, sinh = _math.sinh, sqrt = _math.sqrt, tan = _math.tan,
        tanh = _math.tanh
    }
    e.bit = _bit
    e.os = { clock = _os.clock, difftime = _os.difftime, time = _os.time }
    e.coroutine = {
        create = _coroutine.create,
        resume = _coroutine.resume,
        yield = _coroutine.yield,
        status = _coroutine.status,
        wrap = _coroutine.wrap,
        running = _coroutine.running,
        isyieldable = _coroutine.isyieldable,
    }

    e.assert = _assert
    e.error = _error
    e.ipairs = _ipairs
    e.pairs = _pairs
    e.next = _next
    e.pcall = _pcall
    e.xpcall = _xpcall
    e.select = _select
    e.unpack = _unpack
    e.class = class

    e.setmetatable = _setmetatable
    e.getmetatable = _getmetatable
    e.rawget = _rawget
    e.rawset = _rawset
    e.rawlen = _rawlen
    e.rawequal = _rawequal

    e.loadstring = function(code, custom_env, bytecodeMode)
        if _type(code) ~= "string" then arg_error("loadstring", 1, "string", code) end
        if custom_env ~= nil and _type(custom_env) ~= "table" then arg_error("loadstring", 2, "table", custom_env) end
        if bytecodeMode then _error("Cannot execute bytecode in safe env!", 2) end
        return load_chunk(code, "/input", custom_env or e)
    end
    e.require = scx_require
    e.sleep = function(...)
        e.sc.console.warn("sleep() is deprecated and will be removed in future updates.")
    end

    -- exposed for sandbox wiring below (removed from env after)
    e.__build = true
    return e
end

-- ---------------------------------------------------------------- components

local HEX_LUT = {}
for i = 0, 9 do HEX_LUT[48 + i] = i end
for i = 0, 5 do
    HEX_LUT[65 + i] = 10 + i
    HEX_LUT[97 + i] = 10 + i
end

local draw_pack_buf = {}

local function color_ch(v)
    local x = _math.floor((v or 0) * 255)
    if x >= 0 then
        if x <= 255 then return x else return 255 end
    end
    return 0
end

-- Convert a display Color argument (number | "RRGGBB" | Color) to 24-bit ID.
local function color_to_id(color)
    local ct = _type(color)
    if ct == "table" then
        if color.__sc_type == "Color" then
            return color_ch(color.r) * 65536 + color_ch(color.g) * 256 + color_ch(color.b)
        end
        return 0
    elseif ct == "string" then
        if #color >= 6 then
            local b1, b2, b3, b4, b5, b6 = _string_byte(color, 1, 6)
            local n1, n2, n3, n4, n5, n6 = HEX_LUT[b1], HEX_LUT[b2], HEX_LUT[b3], HEX_LUT[b4], HEX_LUT[b5], HEX_LUT[b6]
            if n1 and n2 and n3 and n4 and n5 and n6 then
                return n1 * 1048576 + n2 * 65536 + n3 * 4096 + n4 * 256 + n5 * 16 + n6
            end
        end
        local r = _tonumber(_string_sub(color, 1, 2), 16)
        local g = _tonumber(_string_sub(color, 3, 4), 16)
        local b = _tonumber(_string_sub(color, 5, 6), 16)
        if r == nil and g == nil and b == nil then return 0 end
        r, g, b = r or 0, g or 0, b or 0
        return (r * 65536 + g * 256 + b) % 0x1000000
    elseif ct == "number" then
        if color ~= color or color == _math.huge or color == -_math.huge then return 0 end
        return _math.floor(color) % 0x1000000
    end
    return 0
end

-- Synchronous RPC returning multiple Lua values (host returns array of results).
local function do_rpc(comp, id, method, args)
    local res = HOST.rpc(comp, id, method, args or {})
    if _type(res) == "table" then
        return _unpack(from_wire(res))
    end
    return from_wire(res)
end

-- Fire-and-forget command: queued on the host and applied by the game on its
-- next tick (or right before the next sync RPC). Void methods only.
-- Remote RPC object proxy (see SCXBridge "$h" handles, e.g. Hologram
-- objects): any method call goes back to the game as
-- Computer.__scxHCall(hid, method, ...). Returns the proxy table.
make_handle_proxy = function(hid)
    local proxy = {}
    local methods = {}
    local mt = {}
    mt.__index = function(_, key)
        if _type(key) ~= "string" then return nil end
        local fn = methods[key]
        if not fn then
            fn = function(...)
                local args = { hid, key }
                local n = _select("#", ...)
                for i = 1, n do
                    args[2 + i] = to_wire((_select(i, ...)))
                end
                local res = HOST.rpc("Computer", 0, "__scxHCall", args)
                if res == nil then return nil end
                if _type(res) == "table" then
                    return _unpack(from_wire(res))
                end
                return from_wire(res)
            end
            methods[key] = fn
        end
        return fn
    end
    return _setmetatable(proxy, mt)
end

local function do_cmd(comp, id, method, args)
    HOST.cmd(comp, id, method, args or {})
end

local font_cache = {}

local function get_font(name)
    if not name then name = "Lexis" end
    local f = font_cache[name]
    if f then return f end
    if HOST.get_font then
        local okh, fh = _pcall(HOST.get_font, name)
        if okh and _type(fh) == "table" then
            font_cache[name] = fh
            return fh
        end
    end
    local res = HOST.rpc("Computer", 0, "getFont", { name })
    if _type(res) == "table" then
        f = res[1]
    else
        f = res
    end
    if f then font_cache[name] = f end
    return f
end

local function make_display_proxy(id, props)
    local p = props or {}
    local width, height = p.width or 0, p.height or 0
    local scale = p.scale or 1
    local did = id

    local proxy = {}
    function proxy.getId() return did end
    function proxy.getDimensions() return width, height end
    function proxy.getSize()
        if height == 0 then return 0, scale end
        return (width / height) * scale, scale
    end
    function proxy.getOptimizationThreshold()
        return HOST.disp_get_threshold(did)
    end
    function proxy.setOptimizationThreshold(v)
        if _type(v) ~= "number" then arg_error("setOptimizationThreshold", 1, "number", v) end
        -- host-side threshold only: SCX mirror rendering does not use the
        -- game-side display optimiser, no RPC needed
        HOST.disp_set_threshold(did, v)
    end
    function proxy.hide() do_cmd("Displays", did, "hide", {}) end
    function proxy.show() do_cmd("Displays", did, "show", {}) end
    function proxy.setRenderDistance(d)
        if _type(d) ~= "number" then arg_error("setRenderDistance", 1, "number", d) end
        do_cmd("Displays", did, "setRenderDistance", { d })
    end
    function proxy.enableTouchScreen(b)
        if _type(b) ~= "boolean" then arg_error("enableTouchScreen", 1, "boolean", b) end
        if p.isAircraftDisplay then _error("Aircraft displays do not support touch screen!", 2) end
        do_cmd("Displays", did, "enableTouchScreen", { b })
    end
    function proxy.autoUpdate(b)
        if _type(b) ~= "boolean" then arg_error("autoUpdate", 1, "boolean", b) end
        -- no-op in SCX mode: displays update only when update() is called
    end
    function proxy.takeSnapshot()
        -- no-op: getPixel reads the live host canvas directly
    end
    function proxy.getTouchData()
        local st = SCX_STATE and SCX_STATE.displays and
            (SCX_STATE.displays[tostring(did)] or SCX_STATE.displays[did])
        if st then
            if st.has then return st.data end
            return nil
        end
        return do_rpc("Displays", did, "getTouchData", {})
    end
    function proxy.getTouchTable()
        local st = SCX_STATE and SCX_STATE.displays and
            (SCX_STATE.displays[tostring(did)] or SCX_STATE.displays[did])
        if st then return st.tbl or {} end
        return do_rpc("Displays", did, "getTouchTable", {})
    end
    function proxy.getPixel(x, y)
        if HOST.disp_get_pixel then
            local cid = HOST.disp_get_pixel(did, x, y)
            if cid == nil then return nil end
            local r = _math.floor(cid / 65536) % 256
            local g = _math.floor(cid / 256) % 256
            local b = cid % 256
            return new_color(r / 255, g / 255, b / 255)
        end
        return do_rpc("Displays", did, "getPixel", { x, y })
    end

    -- Drawing API: operations accumulate on the Rust-side canvas until update().
    proxy._scxGen = 0
    function proxy.clear(color)
        proxy._scxGen = (proxy._scxGen or 0) + 1
        HOST.disp_clear(did, color_to_id(color))
    end
    function proxy.drawPixel(x, y, color)
        if _type(x) ~= "number" or _type(y) ~= "number" then
            _error("Bad argument to drawPixel! Expected number", 2)
        end
        HOST.disp_pixel(did, x, y, color_to_id(color))
    end
    function proxy.drawFromTable(tbl)
        if _type(tbl) ~= "table" then arg_error("drawFromTable", 1, "table", tbl) end
        local n = #tbl
        if n == 0 then return end
        if HOST.disp_pixels_many and width > 0 and height > 0 and width <= 16383 and height <= 16383 then
            local k = 0
            local buf = draw_pack_buf
            for i = 1, n do
                local px = tbl[i]
                if px then
                    local x, y, c = px.x, px.y, px.color
                    if x and y and c then
                        if _type(x) ~= "number" then
                            x = _tonumber(x)
                            if not x then _error("drawFromTable: bad x at index " .. i, 2) end
                        end
                        if _type(y) ~= "number" then
                            y = _tonumber(y)
                            if not y then _error("drawFromTable: bad y at index " .. i, 2) end
                        end
                        local ix = _math.floor(x + 0.5)
                        local iy = _math.floor(y + 0.5)
                        if ix >= 1 and ix <= width and iy >= 1 and iy <= height then
                            k = k + 1
                            buf[k] = iy * 274877906944 + ix * 16777216 + color_to_id(c)
                        end
                    end
                end
            end
            if k > 0 then
                buf[k + 1] = nil
                HOST.disp_pixels_many(did, buf)
            end
            return
        end
        if HOST.disp_draw_table then
            HOST.disp_draw_table(did, tbl)
            return
        end
        for i = 1, n do
            local px = tbl[i]
            if px and px.x and px.y and px.color then
                HOST.disp_pixel(did, px.x, px.y, color_to_id(px.color))
            end
        end
    end
    function proxy.drawSprite(x, y, w, h, pixels, transparent)
        if _type(pixels) ~= "table" then arg_error("drawSprite", 5, "table", pixels) end
        if _type(x) ~= "number" or _type(y) ~= "number"
            or _type(w) ~= "number" or _type(h) ~= "number" then
            _error("drawSprite expects numbers (x, y, w, h)", 2)
        end
        local iw, ih = _math.floor(w), _math.floor(h)
        if iw < 1 or ih < 1 then _error("drawSprite: bad size", 2) end
        if #pixels < iw * ih then
            _error("drawSprite: pixels table is smaller than w*h", 2)
        end
        if HOST.disp_sprite then
            return HOST.disp_sprite(did, _math.floor(x), _math.floor(y), iw, ih, pixels, transparent)
        end
        _error("drawSprite unavailable", 2)
    end
    function proxy.drawJpeg(x, y, w, h, bytes, transparent)
        if _type(bytes) ~= "string" then arg_error("drawJpeg", 5, "string", bytes) end
        if _type(x) ~= "number" or _type(y) ~= "number"
            or _type(w) ~= "number" or _type(h) ~= "number" then
            _error("drawJpeg expects numbers (x, y, w, h)", 2)
        end
        local iw, ih = _math.floor(w), _math.floor(h)
        if iw < 1 or ih < 1 then _error("drawJpeg: bad size", 2) end
        if HOST.disp_jpeg then
            return HOST.disp_jpeg(did, _math.floor(x), _math.floor(y), iw, ih, bytes, transparent)
        end
        _error("drawJpeg unavailable", 2)
    end
    function proxy.drawLine(x, y, x1, y1, color)
        HOST.disp_line(did, x, y, x1, y1, color_to_id(color))
    end
    function proxy.drawCircle(x, y, r, color)
        HOST.disp_circle(did, x, y, r, color_to_id(color), false)
    end
    function proxy.drawFilledCircle(x, y, r, color)
        HOST.disp_circle(did, x, y, r, color_to_id(color), true)
    end
    function proxy.drawTriangle(x1, y1, x2, y2, x3, y3, color)
        HOST.disp_triangle(did, x1, y1, x2, y2, x3, y3, color_to_id(color), false)
    end
    function proxy.drawFilledTriangle(x1, y1, x2, y2, x3, y3, color)
        HOST.disp_triangle(did, x1, y1, x2, y2, x3, y3, color_to_id(color), true)
    end
    function proxy.drawRect(x, y, w, h, color)
        HOST.disp_rect(did, x, y, w, h, color_to_id(color), false)
    end
    function proxy.drawFilledRect(x, y, w, h, color)
        HOST.disp_rect(did, x, y, w, h, color_to_id(color), true)
    end
    function proxy.drawWithPoints(points, color)
        if _type(points) ~= "table" then arg_error("drawWithPoints", 1, "table", points) end
        local n = #points
        if n > 64 then _error("PointTable length larger than 64", 2) end
        if n % 2 ~= 0 then _error("PointTable length should be divisible by 2", 2) end
        local flat = {}
        for i = 1, n do
            local v = points[i]
            if _type(v) ~= "number" then
                _error("bad value at index " .. i .. ". Expected number. Got " .. _type(v) .. " instead!", 2)
            end
            local r = _math.floor(v + 0.5)
            points[i] = r
            flat[i] = r
        end
        HOST.disp_points(did, flat, color_to_id(color))
    end
    function proxy.drawText(x, y, text, color, fontName, maxWidth, wordWrappingEnabled)
        if _type(x) ~= "number" then arg_error("drawText", 1, "number", x) end
        if _type(y) ~= "number" then arg_error("drawText", 2, "number", y) end
        if fontName ~= nil and _type(fontName) ~= "string" then arg_error("drawText", 5, "string", fontName) end
        fontName = fontName or "Lexis"
        local font = get_font(fontName)
        if not font then _error("Failed to get font: " .. _tostring(fontName), 2) end
        text = sc_tostring(text)
        if text == "" then return end
        color = color == nil and "EEEEEE" or color
        local cid = color_to_id(color)
        if maxWidth == nil then maxWidth = width end
        if wordWrappingEnabled == nil then wordWrappingEnabled = true end
        HOST.disp_text(did, x, y, text, cid, fontName, font, maxWidth, wordWrappingEnabled)
    end
    function proxy.setClip(x, y, w, h)
        if _type(x) ~= "number" or _type(y) ~= "number" or _type(w) ~= "number" or _type(h) ~= "number" then
            _error("setClip expects 4 numbers", 2)
        end
        HOST.disp_set_clip(did, x, y, w, h)
    end
    function proxy.resetClip()
        HOST.disp_reset_clip(did)
    end
    function proxy.loadImage(w, h, path, customSearch)
        if _type(w) ~= "number" or _type(h) ~= "number" or _type(path) ~= "string"
            or _math.floor(w) ~= w or _math.floor(h) ~= h then
            _error("Bad arguments to loadImage!", 2)
        end
        local fileLocation = customSearch and path
            or ("$CONTENT_632be32f-6ebd-414e-a061-d45906ae4dc6/DisplayImages/" .. path)
        if HOST.disp_load_image and (not customSearch or _string_sub(fileLocation, 1, 9) == "$CONTENT_") then
            local okf, done = _pcall(HOST.disp_load_image, did, w, h, fileLocation)
            if okf and done then return end
        end
        local imageTbl = nil
        if _type(fileLocation) == "string" and HOST.json_file then
            local okj, resj = _pcall(HOST.json_file, fileLocation)
            if okj and _type(resj) == "table" then imageTbl = resj end
        end
        if _type(imageTbl) ~= "table" then
            imageTbl = do_rpc("Computer", 0, "jsonOpen", { fileLocation })
        end
        if _type(imageTbl) ~= "table" then _error("Image doesnt exist", 2) end
        local px, py = 1, 1
        local n = #imageTbl
        if HOST.disp_pixels_many and width > 0 and height > 0 and width <= 16383 and height <= 16383 then
            local k = 0
            local buf = draw_pack_buf
            for i = 1, n do
                if px > width then break end
                if py <= height then
                    k = k + 1
                    buf[k] = py * 274877906944 + px * 16777216 + color_to_id(imageTbl[i])
                end
                py = py + 1
                if py > h then
                    py = 1
                    px = px + 1
                end
            end
            if k > 0 then
                buf[k + 1] = nil
                HOST.disp_pixels_many(did, buf)
            end
        else
            for i = 1, n do
                HOST.disp_pixel(did, px, py, color_to_id(imageTbl[i]))
                py = py + 1
                if py > h then
                    py = 1
                    px = px + 1
                end
            end
        end
    end
    function proxy.calcTextSize(text, fontName, maxWidth, wordWrappingEnabled, dynamicHeight)
        if _type(text) ~= "string" then arg_error("calcTextSize", 1, "string", text) end
        fontName = fontName or "Lexis"
        local trueFont = get_font(fontName)
        if not trueFont then _error("Failed getting font! Error message: unknown font", 2) end
        if wordWrappingEnabled == nil then wordWrappingEnabled = true end
        if maxWidth == nil then maxWidth = width end
        if dynamicHeight == nil then dynamicHeight = false end
        local stringSize = env_sc_utf8_len(text)
        if not wordWrappingEnabled then
            if dynamicHeight then
                local hh = 0
                local index = 1
                while index <= #text do
                    local ch = env_sc_utf8_char_at(text, index)
                    local cs = trueFont.charset and trueFont.charset[ch]
                    if cs and #cs > hh then hh = #cs end
                    index = index + #ch
                end
                return stringSize * trueFont.fontWidth, hh
            end
            return stringSize * trueFont.fontWidth, trueFont.fontHeight
        end
        local clampedMax = maxWidth == 0 and 1 or maxWidth
        local usedWidth = stringSize * trueFont.fontWidth
        if usedWidth > maxWidth then usedWidth = maxWidth end
        if usedWidth < 0 then usedWidth = 0 end
        local usedHeight = (1 + _math.floor((stringSize * trueFont.fontWidth) / clampedMax)) * trueFont.fontHeight
        return usedWidth, usedHeight
    end
    function proxy.drawASCFText(...) end
    function proxy.calcASCFTextSize(...) return 0, 0 end
    function proxy.update()
        HOST.disp_update(did)
    end
    -- deprecated no-ops
    function proxy.setMaxBuffer() end
    function proxy.optimize() end
    proxy.__sc_component = "Displays"
    proxy.__sc_id = did
    return proxy
end

local function make_terminal_proxy(id, props)
    local did = id
    local proxy = {}
    function proxy.getId() return did end
    function proxy.send(msg)
        do_cmd("Terminals", did, "send", { to_wire(msg) })
    end
    function proxy.clear()
        do_cmd("Terminals", did, "clear", {})
    end
    function proxy.clearInputHistory() end
    function proxy.receivedInputs()
        return do_rpc("Terminals", did, "receivedInputs", {})
    end
    function proxy.getInput()
        return do_rpc("Terminals", did, "getInput", {})
    end
    proxy.__sc_component = "Terminals"
    proxy.__sc_id = did
    return proxy
end

local function make_keyboard_proxy(id, props)
    local kid = id
    local proxy = {}
    function proxy.getId() return kid end
    function proxy.getLatestKeystroke()
        local st = SCX_STATE and SCX_STATE.keyboards and
            (SCX_STATE.keyboards[tostring(kid)] or SCX_STATE.keyboards[kid])
        if st then return st.key end
        return do_rpc("Keyboards", kid, "getLatestKeystroke", {})
    end
    function proxy.isPressed()
        local st = SCX_STATE and SCX_STATE.keyboards and
            (SCX_STATE.keyboards[tostring(kid)] or SCX_STATE.keyboards[kid])
        if st then return st.pressed == true end
        return do_rpc("Keyboards", kid, "isPressed", {})
    end
    proxy.__sc_component = "Keyboards"
    proxy.__sc_id = kid
    return proxy
end

local function make_generic_proxy(comp_type, id, props)
    -- Generic RPC-only proxy for components not yet natively emulated.
    local proxy = {}
    function proxy.getId() return id end
    local mt = {}
    mt.__index = function(t, key)
        if key:sub(1, 2) == "__" then return nil end
        local fn = function(...)
            local args = {}
            local n = _select("#", ...)
            for i = 1, n do
                local a = _select(i, ...)
                args[i] = to_wire(a)
            end
            local is_void_cmd = false
            if comp_type == "Lights" and key == "setColor" then
                local raw = _select(1, ...)
                local rt = _type(raw)
                if not ((rt == "table" and raw.__sc_type == "Color") or rt == "string" or rt == "number") then
                    _error("bad argument color to 'Lights.setColor' (Color or string or number expected, got " .. rt .. ")", 2)
                end
                is_void_cmd = true
            elseif comp_type == "Speakers" then
                if key == "beep" or key == "longBeep" or key == "stopAllAudio" then
                    is_void_cmd = true
                end
            end
            if is_void_cmd then
                do_cmd(comp_type, id, key, args)
                return nil
            end
            local res = HOST.rpc(comp_type, id, key, args)
            if res == nil then return nil end
            if _type(res) == "table" then
                return _unpack(from_wire(res))
            end
            return from_wire(res)
        end
        return fn
    end
    return _setmetatable(proxy, mt)
end

local function make_camera_proxy(id, props)
    local proxy = make_generic_proxy("Cameras", id, props)
    local videoState = {}
    local offX, offY = 0, 0

    local function probe_draw(display, sliceStart, actual, w, h, scale)
        local did = display.getId()
        local res = HOST.rpc("Cameras", id, "__scxProbe", { w, h, sliceStart, actual, true })
        if _type(res) ~= "table" then return end
        local t = tonumber(res[1]) or 0
        local hex = res[2]
        if _type(hex) == "string" and #hex > 0 and HOST.disp_camera_color then
            HOST.disp_camera_color(did, hex, t, offX, offY, scale)
        end
    end

    local function render_video(display, sliceWidth, width, height)
        if _type(display) ~= "table" or not display.getId then
            _error("Camera.video: bad display argument", 2)
        end
        if _type(sliceWidth) ~= "number" then
            _error("Camera.video: sliceWidth must be a number", 2)
        end
        local did = display.getId()
        local dw, dh = display.getDimensions()
        local sw = _math.floor(sliceWidth)
        if sw < 1 then sw = 1 end
        local w, h, scale
        if width == nil and height == nil then
            w, h = dw, dh
            scale = _math.ceil(h / 96)
            if scale < 1 then scale = 1 elseif scale > 8 then scale = 8 end
            local iw = _math.ceil(w / scale)
            local ih = _math.ceil(h / scale)
            local st = videoState[did]
            if not st or st.sw ~= sw or st.w ~= w or st.h ~= h then
                st = { idx = 1, sw = sw, w = w, h = h, iw = iw, ih = ih, scale = scale }
                videoState[did] = st
            end
            local batch = 3
            local start = st.idx
            local endp = _math.min(start + sw * batch - 1, w)
            st.idx = start + sw * batch
            if st.idx > w then st.idx = 1 end
            local i0 = _math.floor((start - 1) / scale) + 1
            local i1 = _math.floor((endp - 1) / scale) + 1
            if i1 > iw then i1 = iw end
            local actual = i1 - i0 + 1
            if actual >= 1 then
                probe_draw(display, i0, actual, iw, ih, scale)
            end
        else
            local w2 = width or dw
            local h2 = height or dh
            local st = videoState[did]
            if not st or st.sw ~= sw or st.w ~= w2 or st.h ~= h2 or st.scale ~= 1 then
                st = { idx = 1, sw = sw, w = w2, h = h2, iw = w2, ih = h2, scale = 1 }
                videoState[did] = st
            end
            local start = st.idx
            local actual = _math.min(sw, w2 - start + 1)
            st.idx = start + sw
            if st.idx > w2 then st.idx = 1 end
            probe_draw(display, start, actual, w2, h2, 1)
        end
    end

    local function render_frame(display, width, height)
        if _type(display) ~= "table" or not display.getId then
            _error("Camera.frame: bad display argument", 2)
        end
        local dw, dh = display.getDimensions()
        local w, h, scale
        if width == nil and height == nil then
            w, h = dw, dh
            scale = _math.ceil(h / 96)
            if scale < 1 then scale = 1 elseif scale > 8 then scale = 8 end
        else
            w = width or dw
            h = height or dh
            scale = 1
        end
        local iw = _math.ceil(w / scale)
        local ih = _math.ceil(h / scale)
        local chunk = 16
        local sx = 1
        while sx <= iw do
            local actual = _math.min(chunk, iw - sx + 1)
            probe_draw(display, sx, actual, iw, ih, scale)
            sx = sx + actual
        end
    end

    proxy.video = render_video
    proxy.advancedVideo = render_video
    proxy.frame = render_frame
    proxy.advancedFrame = render_frame
    local function unsupported(name)
        _error("Camera." .. name .. " is not supported in SCX host rendering", 2)
    end
    proxy.depthFrame = function() unsupported("depthFrame") end
    proxy.maskedFrame = function() unsupported("maskedFrame") end
    proxy.customVideo = function() unsupported("customVideo") end
    proxy.customFrame = function() unsupported("customFrame") end
    proxy.setOffsetX = function(v)
        if _type(v) ~= "number" then _error("Camera.setOffsetX: number expected", 2) end
        offX = _math.floor(v)
    end
    proxy.setOffsetY = function(v)
        if _type(v) ~= "number" then _error("Camera.setOffsetY: number expected", 2) end
        offY = _math.floor(v)
    end
    return proxy
end

-- ---------------------------------------------------------------- sc.* modules
-- ScrapComputers' own modules (embedded in the host binary, see computer.rs)
-- are compiled into an internal environment with a small `sm` shim, then
-- exposed on `sc` exactly like EnvManager does in the original mod.

local MODULE_ORDER = {
    "ErrorHandler", "Table", "Metatable", "Util", "UTF8", "String", "Time",
    "Vector2", "Vector3", "Color", "JSON",
    "Base64", "Base91", "LZ4", "MD5", "SHA256", "AES256", "QRCode",
    "BitStream", "KWC", "NBS", "MIDI",
    "Audio", "VirtualDisplay", "Multidisplay",
}

local function load_sc_modules()
    local MODS = SCX_MODS or {}
    local menv = {}
    menv.string = _string
    menv.table = _table
    menv.math = _math
    menv.bit = _bit
    menv.os = _os
    menv.pairs = _pairs
    menv.ipairs = _ipairs
    menv.next = _next
    menv.tostring = _tostring
    menv.tonumber = _tonumber
    menv.select = _select
    menv.unpack = _unpack
    menv.error = _error
    menv.assert = _assert
    menv.pcall = _pcall
    menv.xpcall = _xpcall
    menv.rawget = _rawget
    menv.rawset = _rawset
    menv.rawlen = _rawlen
    menv.rawequal = _rawequal
    menv.setmetatable = _setmetatable
    menv.getmetatable = _getmetatable
    menv.class = class

    -- type() that reports SCX Vec3/Color tables as "Vec3"/"Color" like the
    -- game's own userdata, so the mod's assertArgument checks accept them.
    local function mod_type(v)
        local tt = _type(v)
        if tt == "table" then
            local st = v.__sc_type
            if st then return st end
        end
        return tt
    end
    menv.type = mod_type

    local scmods = {}
    scmods.backend = { virtualDisplayCache = {}, displayCameraDraw = {} }
    scmods.errorHandler = {}
    scmods.types = {}
    scmods.toString = function(v)
        local tv = mod_type(v)
        if tv == "string" then return v end
        if tv == "table" then
            if scmods.table and scmods.table.toString then return scmods.table.toString(v) end
            return sc_tostring(v)
        end
        if tv == "nil" then return "nil" end
        return _tostring(v)
    end

    scmods.languageManager = {
        translatable = function(k, ...) return k end,
    }
    scmods.fontManager = {
        getFont = function(name) return get_font(name) end,
        getDefaultFontName = function() return "Lexis" end,
    }
    scmods.ascfManager = {
        applyDisplayFunctions = function(_) end,
    }

    -- dataList shim: NBS/MIDI players look up the internal speaker object to
    -- fast-play sounds. Route it to the game through the normal RPC.
    local speaker_handles = {}
    local function speaker_handle(id)
        local h = speaker_handles[id]
        if not h then
            h = {}
            h.SC_PRIVATE_fastPlaySound = function(name, params, dur)
                HOST.cmd("Speakers", id, "SC_PRIVATE_fastPlaySound",
                    { name, to_wire(params or {}), dur or 40 })
            end
            speaker_handles[id] = h
        end
        return h
    end
    scmods.dataList = _setmetatable({}, {
        __index = function(_, k)
            if k == "Speakers" then
                return _setmetatable({}, {
                    __index = function(_, id) return speaker_handle(id) end,
                })
            end
            return {}
        end,
    })

    menv.sm = {
        scrapcomputers = scmods,
        noise = {
            noise2d = sm_noise2d,
            noise3d = sm_noise3d,
            octaveNoise2d = sm_octave_noise2d,
            octaveNoise3d = sm_octave_noise3d,
        },
        color = { new = new_color },
        vec3 = {
            new = new_vec3,
            zero = function() return new_vec3(0, 0, 0) end,
            one = function() return new_vec3(1, 1, 1) end,
        },
        uuid = make_uuid_table(),
        vec2 = {
            new = function(x, y) return { x = x or 0, y = y or 0 } end,
        },
        util = {
            clamp = function(v, lo, hi)
                if v < lo then return lo elseif v > hi then return hi else return v end
            end,
            lerp = function(a, b, t) return a + (b - a) * t end,
        },
        json = {
            open = function(path, _safe)
                if _type(path) == "string" and _string_find(path, "audio%.json$")
                    and SCX_AUDIO_JSON ~= nil then
                    return SCX_AUDIO_JSON
                end
                if _type(path) == "string" and HOST.json_file then
                    local okf, resf = _pcall(HOST.json_file, path)
                    if okf and resf ~= nil then return resf end
                end
                local ok, res = _pcall(do_rpc, "Computer", 0, "jsonOpen", { path })
                if ok then return res or {} end
                return {}
            end,
            fileExists = function(path)
                if _type(path) == "string" and HOST.json_file_exists then
                    local okf, resf = _pcall(HOST.json_file_exists, path)
                    if okf and resf ~= nil then return resf == true end
                end
                local ok, res = _pcall(do_rpc, "Computer", 0, "jsonFileExists", { path })
                return ok and res == true
            end,
            parseJsonString = function(s)
                if _type(s) == "string" and HOST.json_parse then
                    local okp, resp = _pcall(HOST.json_parse, s)
                    if okp and resp ~= nil then return resp end
                end
                return do_rpc("Computer", 0, "jsonParse", { s })
            end,
        },
        isServerMode = function() return true end,
    }

    local function run_src(name, src)
        local chunk, err = loadstring(src, "@scx_mod_" .. name .. ".lua")
        if not chunk then
            HOST.log("#F14C4C[SCX] module " .. name .. " compile error: " .. _tostring(err) .. "\n")
            return
        end
        _setfenv(chunk, menv)
        local ok, rerr = _pcall(chunk)
        if not ok then
            HOST.log("#F14C4C[SCX] module " .. name .. " load error: " .. _tostring(rerr) .. "\n")
        end
    end

    -- Syntax.lua runs dofile("./Tokenizer.lua") / dofile("./Comment.lua");
    -- map those to the embedded syntax sources.
    menv.dofile = function(path)
        local fname = _string_match(path, "([^/]+)%.lua$") or path
        local syn = SCX_SYNTAX_SRC or {}
        local src = syn[fname]
        if src then run_src("syntax_" .. fname, src) end
    end

    for i = 1, #MODULE_ORDER do
        local name = MODULE_ORDER[i]
        local src = MODS[name]
        if src then run_src(name, src) end
    end
    -- Syntax.lua itself dofiles ./Tokenizer.lua and ./Comment.lua through
    -- menv.dofile above, so loading "Syntax" pulls in all three in order.
    scmods.syntax = scmods.syntax or {}
    local syn = SCX_SYNTAX_SRC or {}
    if syn["Syntax"] then run_src("syntax_Syntax", syn["Syntax"]) end
    return scmods
end

local function singularize_type(name)
    name = _string.lower(name)
    if _string_sub(name, -3) == "ies" then
        return _string_sub(name, 1, -4) .. "y"
    elseif _string_match(name, "[sxz]es$") or _string_match(name, "[cs]hes$") then
        return _string_sub(name, 1, -2)
    elseif _string_sub(name, -1) == "s"
        and (_string_sub(name, -2) ~= "ss" or not _string_match(_string_sub(name, -3, -3), "[aeiou]")) then
        return _string_sub(name, 1, -2)
    else
        return name
    end
end

local function build_sc(e)
    local sc = {}
    local scmods = load_sc_modules()
    local function mod_table(name)
        local t = scmods[name]
        if t == nil then return {} end
        if not (scmods.table and scmods.table.clone) then return t end
        return scmods.table.clone(t)
    end

    local function proxies_for(component_type, maker)
        local out = {}
        local list = COMPONENTS[component_type] or {}
        for i = 1, #list do
            local item = list[i]
            out[i] = maker(item.id, item.props or {})
        end
        return out
    end

    sc.getDisplays = function() return proxies_for("Displays", make_display_proxy) end
    sc.getTerminals = function() return proxies_for("Terminals", make_terminal_proxy) end
    sc.getKeyboards = function() return proxies_for("Keyboards", make_keyboard_proxy) end
    sc.getDrives = function()
        local out = {}
        local list = COMPONENTS["Harddrives"] or {}
        for i = 1, #list do
            local item = list[i]
            out[i] = make_generic_proxy("Harddrives", item.id, item.props or {})
        end
        return out
    end
    local function generic_getter(component_type)
        return function()
            return proxies_for(component_type, function(id, props)
                return make_generic_proxy(component_type, id, props)
            end)
        end
    end
    sc.getHolograms = generic_getter("Holograms")
    sc.getRadars = generic_getter("Radars")
    sc.getNetworkPorts = generic_getter("NetworkPorts")
    sc.getCameras = function()
        return proxies_for("Cameras", function(id, props)
            return make_camera_proxy(id, props)
        end)
    end
    sc.getSpeakers = generic_getter("Speakers")
    sc.getMotors = generic_getter("Motors")
    sc.getLasers = generic_getter("Lasers")
    sc.getGPSs = generic_getter("GPSs")
    sc.getSeatControllers = generic_getter("SeatControllers")
    sc.getLights = generic_getter("Lights")
    sc.getGravityControllers = generic_getter("GravityControllers")
    sc.getRadarWarningReceivers = generic_getter("RadarWarningReceivers")
    sc.getCollisionDetectors = generic_getter("CollisionDetectors")
    sc.getPowerSources = generic_getter("PowerComponents")

    local KNOWN_TYPES = {
        Displays = true, Terminals = true, Keyboards = true,
        Harddrives = true, Speakers = true, Holograms = true,
        Radars = true, NetworkPorts = true, Cameras = true, Motors = true,
        Lasers = true, GPSs = true, SeatControllers = true, Lights = true,
        GravityControllers = true, RadarWarningReceivers = true,
        CollisionDetectors = true, PowerComponents = true,
        InputRegisters = true, OutputRegisters = true,
        Antennas = true
    }

    sc.getComponents = function(component_type)
        if _type(component_type) ~= "string" then arg_error("getComponents", 1, "string", component_type) end
        if not KNOWN_TYPES[component_type] then
            _error("Component type '" .. component_type .. "' is not available!", 2)
        end
        local list = COMPONENTS[component_type] or {}
        local out = {}
        for i = 1, #list do
            local item = list[i]
            out[i] = make_generic_proxy(component_type, item.id, item.props or {})
        end
        return out
    end

    sc.getAllComponents = function()
        local output = {}
        for t in _pairs(KNOWN_TYPES) do
            output[t] = sc.getComponents(t)
        end
        return output
    end
    sc.getReg = function(name)
        if _type(name) ~= "string" then arg_error("getReg", 1, "string", name) end
        local regs = SCX_STATE and SCX_STATE.registers
        if _type(regs) == "table" then
            for _, r in _pairs(regs) do
                if _type(r) == "table" and r.name == name then
                    return r.power
                end
            end
        end
        -- cache miss (or no state snapshot): ask the game directly
        local r = do_rpc("Registers", 0, "get", { name })
        if r == nil then _error("Input Register not found!", 2) end
        return r
    end
    sc.setReg = function(name, power)
        if _type(name) ~= "string" then arg_error("setReg", 1, "string", name) end
        local pt = _type(power)
        if pt ~= "number" and pt ~= "boolean" then
            arg_error("setReg", 2, "number or boolean", power)
        end
        if pt == "boolean" then power = power and 1 or 0 end
        do_cmd("Registers", 0, "set", { name, power })
        -- best-effort local update so a same-tick getReg sees the new value
        local regs = SCX_STATE and SCX_STATE.registers
        if _type(regs) == "table" then
            for _, r in _pairs(regs) do
                if _type(r) == "table" and r.name == name then
                    r.power = power
                end
            end
        end
    end

    sc.console = {
        info = function(...) HOST.log("#E5E5E5[ #3B8EEAINFO #E5E5E5]: " .. _string_format(...) .. "\n") end,
        warn = function(...) HOST.log("#E5E5E5[ #F5F543WARN #E5E5E5]: " .. _string_format(...) .. "\n") end,
        error = function(...) HOST.log("#E5E5E5[ #F14C4CERROR #E5E5E5]: " .. _string_format(...) .. "\n") end,
        log = function(...) HOST.log(_string_format(...)) end,
    }

    -- modules: delegated to game (config/power) or host-side utils
    sc.config = {
        getConfigNames = function() return do_rpc("Computer", 0, "getConfigNames", {}) end,
        getTotalConfigurations = function() return do_rpc("Computer", 0, "getTotalConfigurations", {}) end,
        configExists = function(id) return do_rpc("Computer", 0, "configExists", { id }) end,
        nameToId = function(name) return do_rpc("Computer", 0, "nameToId", { name }) end,
        getConfig = function(id) return do_rpc("Computer", 0, "getConfig", { id }) end,
        getConfigByIndex = function(i) return do_rpc("Computer", 0, "getConfigByIndex", { i }) end,
    }
    sc.power = {
        getConsumtion = function()
            local p = SCX_STATE and SCX_STATE.power
            if _type(p) == "table" then return p[1] or 0 end
            return do_rpc("Computer", 0, "getPowerInfo", {})
        end,
        getReceivingPower = function()
            local p = SCX_STATE and SCX_STATE.power
            if _type(p) == "table" then return p[2] or 0 end
            local a, b = do_rpc("Computer", 0, "getPowerInfo", {})
            return b or 0
        end,
    }
    sc.isUnsafeEnvEnabled = function() return not FLAGS.safe end

    sc.table = mod_table("table")
    sc.util = mod_table("util")
    sc.utf8 = mod_table("utf8")
    sc.string = mod_table("string")
    sc.time = mod_table("time")
    sc.vec2 = mod_table("vector2")
    sc.vec3 = mod_table("vector3")
    sc.vec3.new = new_vec3 -- kept for scripts written against the first SCX proxy
    sc.color = mod_table("color")
    sc.color.new = new_color -- kept for scripts written against the first SCX proxy
    sc.json = {
        isSafe = function(root)
            if scmods.json and scmods.json.isSafe then return scmods.json.isSafe(root) end
            return true
        end,
        toString = function(root, prettify, indent)
            if scmods.json and scmods.json.toString then
                return scmods.json.toString(root, true, prettify, indent)
            end
            return sc_tostring(root)
        end,
        toTable = function(s)
            if _type(s) == "string" and HOST.json_parse then
                local okp, resp = _pcall(HOST.json_parse, s)
                if okp and resp ~= nil then return resp end
            end
            return do_rpc("Computer", 0, "jsonParse", { s })
        end,
    }
    sc.base64 = mod_table("base64")
    sc.base91 = mod_table("base91")
    sc.lz4 = mod_table("lz4")
    sc.kwc = mod_table("keywordCompression")
    sc.keywordCompression = sc.kwc
    sc.md5 = mod_table("md5")
    sc.sha256 = mod_table("sha256")
    sc.aes256 = mod_table("aes256")
    sc.qrcode = mod_table("qrcode")
    sc.bitstream = mod_table("bitstream")
    sc.virtualdisplay = mod_table("virtualdisplay")
    sc.multidisplay = mod_table("multidisplay")
    -- Native multidisplay: when every given display is a host-rendered
    -- display proxy of this computer, build the composite canvas in Rust
    -- (draws/raster in Rust, update() blits slices into the physical
    -- displays). The pure-Lua virtualdisplay emulation (per-pixel Lua
    -- buffer + per-pixel drawPixel FFI) is kept as fallback for anything
    -- else (addon displays, virtual displays, mismatched arguments).
    do
        local orig_new = scmods.multidisplay and scmods.multidisplay.new
        local function try_native_multi(displays, columns, rows)
            if not HOST.disp_multi_new then return nil end
            if _type(displays) ~= "table" or _type(columns) ~= "number" or _type(rows) ~= "number" then
                return nil
            end
            if _math.floor(columns) ~= columns or _math.floor(rows) ~= rows then return nil end
            local n = #displays
            if n < 1 or columns < 1 or rows < 1 or columns * rows ~= n then return nil end
            local ids = {}
            local dw, dh, scale
            for i = 1, n do
                local d = displays[i]
                if _type(d) ~= "table" or _type(d.getId) ~= "function"
                    or _type(d.getDimensions) ~= "function" then
                    return nil
                end
                local ok, id = _pcall(d.getId, d)
                if not ok or _type(id) ~= "number" then return nil end
                local ok2, w, h = _pcall(d.getDimensions, d)
                if not ok2 or _type(w) ~= "number" or _type(h) ~= "number" then return nil end
                if i == 1 then
                    dw, dh = w, h
                    local oks, sx = _pcall(d.getSize, d)
                    scale = (oks and _type(sx) == "number") and sx or 1
                elseif w ~= dw or h ~= dh then
                    return nil
                end
                ids[i] = id
            end
            local okm, mid = _pcall(HOST.disp_multi_new, ids, columns, rows, dw, dh)
            if not okm or _type(mid) ~= "number" then return nil end
            local W, H = dw * columns, dh * rows
            local proxy = make_display_proxy(mid, { width = W, height = H, scale = scale })
            -- Touch/visibility are forwarded to the physical displays.
            local function each_child(method, ...)
                for i = 1, n do
                    local child = displays[i]
                    local fn = child[method]
                    -- display proxy methods are closures and take NO self
                    -- (e.g. function proxy.enableTouchScreen(b)); passing the
                    -- proxy as self made `b` a table and the validation threw,
                    -- leaving touch disabled on every physical display.
                    if fn then fn(...) end
                end
            end
            proxy.hide = function() each_child("hide") end
            proxy.show = function() each_child("show") end
            proxy.setRenderDistance = function(dist) each_child("setRenderDistance", dist) end
            proxy.enableTouchScreen = function(b) each_child("enableTouchScreen", b) end
            proxy.getTouchData = function()
                for idx = 1, n do
                    local ok, td = _pcall(displays[idx].getTouchData, displays[idx])
                    if ok and _type(td) == "table" then
                        local row = _math.floor((idx - 1) / columns)
                        local col = (idx - 1) % columns
                        return {
                            x = td.x + col * dw,
                            y = td.y + row * dh,
                            state = td.state,
                            pressType = td.pressType,
                            name = td.name,
                        }
                    end
                end
            end
            proxy.getTouchTable = function()
                local out = {}
                for idx = 1, n do
                    local ok, tt = _pcall(displays[idx].getTouchTable, displays[idx])
                    if ok and _type(tt) == "table" then
                        local row = _math.floor((idx - 1) / columns)
                        local col = (idx - 1) % columns
                        for name, td in _pairs(tt) do
                            if _type(td) == "table" then
                                out[name] = {
                                    x = td.x + col * dw,
                                    y = td.y + row * dh,
                                    state = td.state,
                                }
                            end
                        end
                    end
                end
                return out
            end
            return proxy
        end
        sc.multidisplay.new = function(displays, columns, rows)
            local p = try_native_multi(displays, columns, rows)
            if p then return p end
            if orig_new then return orig_new(displays, columns, rows) end
            _error("multidisplay unavailable", 2)
        end
    end
    sc.midi = mod_table("midi")
    sc.audio = mod_table("audio")
    sc.nbs = {
        loadNBS = scmods.nbs and scmods.nbs.loadNBS,
        createPlayer = scmods.nbs and scmods.nbs.createPlayer,
    }
    sc.syntax = {
        highlightCode = scmods.syntax and scmods.syntax.highlightCode,
        highlightComments = scmods.syntax and scmods.syntax.highlightComment,
        tokenize = scmods.syntax and scmods.syntax.tokenize,
    }
    local function host_examples()
        if HOST.get_examples then
            local ok, res = _pcall(HOST.get_examples)
            if ok and _type(res) == "table" then return res end
        end
        return nil
    end
    sc.example = {
        getExamples = function()
            local h = host_examples()
            if h then return h end
            return do_rpc("Computer", 0, "exampleGetExamples", {})
        end,
        getTotalExamples = function()
            local h = host_examples()
            if h then return #h end
            return do_rpc("Computer", 0, "exampleGetTotalExamples", {})
        end,
    }
    sc.language = {
        translatable = function(key, ...) return key end,
        getSelectedLanguage = function() return do_rpc("Computer", 0, "languageGetSelectedLanguage", {}) end,
        getLanguages = function()
            if HOST.get_languages then
                local ok, res = _pcall(HOST.get_languages)
                if ok and _type(res) == "table" and #res > 0 then return res end
            end
            return do_rpc("Computer", 0, "languageGetLanguages", {})
        end,
        getTotalLanguages = function()
            if HOST.get_languages then
                local ok, res = _pcall(HOST.get_languages)
                if ok and _type(res) == "table" and #res > 0 then return #res end
            end
            return do_rpc("Computer", 0, "languageGetTotalLanguages", {})
        end,
    }
    local component_types = {}
    for t in _pairs(KNOWN_TYPES) do
        component_types[singularize_type(t)] = t
    end
    sc.component = {
        types = component_types,
        getComponentTypes = function()
            local out = {}
            local i = 0
            for t in _pairs(KNOWN_TYPES) do i = i + 1; out[i] = t end
            return out
        end,
    }
    sc.font = {
        getFontNames = function()
            if HOST.get_font_names then
                local ok, res = _pcall(HOST.get_font_names)
                if ok and _type(res) == "table" and #res > 0 then return res end
            end
            return do_rpc("Computer", 0, "getFontNames", {})
        end,
        getDefaultFontName = function() return "Lexis" end,
        getFont = function(name)
            local f = get_font(name)
            return f
        end,
        getDefaultFont = function() return get_font("Lexis") end,
        register = function(name, fontTbl)
            if _type(name) ~= "string" or name == "" then
                _error("sc.font.register(name, fontTable): name must be a string", 2)
            end
            if _type(fontTbl) ~= "table" then
                _error("sc.font.register(name, fontTable): fontTable must be a table", 2)
            end
            if not HOST.disp_font_register then _error("font register unavailable", 2) end
            HOST.disp_font_register(name, fontTbl)
            font_cache[name] = fontTbl
            return true
        end,
    }
    sc.ascfont = {
        getFontNames = function() return {} end,
        getFontInfo = function(n) return nil end,
        calcTextSize = function(...) return 0, 0 end,
        drawText = function(...) end,
        applyDisplayFunctions = function() end,
    }

    -- ------------------------------------------------------------------
    -- sc.net: world-local LAN bus between computers (shared scx-host)
    -- Message data may contain plain tables, strings, numbers, booleans,
    -- Color/Vec3/Quat tables.
    -- ------------------------------------------------------------------
    sc.net = {
        send = function(channel, data)
            if _type(channel) ~= "string" or channel == "" then
                _error("sc.net.send(channel, data): channel must be a non-empty string", 2)
            end
            if not HOST.net_send then _error("sc.net unavailable", 2) end
            return HOST.net_send(channel, to_wire(data))
        end,
        recv = function(channel)
            if _type(channel) ~= "string" then
                _error("sc.net.recv(channel): channel must be a string", 2)
            end
            if not HOST.net_recv then return nil end
            local ok, list = _pcall(HOST.net_recv, channel)
            if not ok or _type(list) ~= "table" or #list == 0 then return nil end
            local out = {}
            for i = 1, #list do
                local m = list[i]
                out[i] = { from = m.from, seq = m.seq, data = from_wire(m.data) }
            end
            return out
        end,
        clear = function(channel)
            if _type(channel) == "string" and HOST.net_clear then
                _pcall(HOST.net_clear, channel)
            end
        end,
    }

    -- ------------------------------------------------------------------
    -- sc.http: async HTTP(S) GET via the host process (WinHTTP)
    -- sc.http.get(url, callback[, timeout_ms])
    -- callback(ok, status, body_or_err)
    -- ------------------------------------------------------------------
    local http_cbs = {}
    local http_pump
    http_pump = function()
        if HOST.player_pump then _pcall(HOST.player_pump) end
        if not HOST.http_poll then return end
        local ok, list = _pcall(HOST.http_poll)
        if not ok or _type(list) ~= "table" then return end
        for i = 1, #list do
            local r = list[i]
            local cb = http_cbs[r.id]
            if cb then
                http_cbs[r.id] = nil
                local okc, err = _pcall(cb, r.ok == true, _tonumber(r.status) or 0,
                    r.ok == true and r.body or r.err)
                if not okc then
                    HOST.log("#F14C4C[SCX] http callback error: " .. _tostring(err) .. "\n")
                end
            end
        end
    end
    sc.http = {
        get = function(url, callback, timeout_ms)
            if _type(url) ~= "string" then
                _error("sc.http.get(url, callback): url must be a string", 2)
            end
            if _type(callback) ~= "function" then
                _error("sc.http.get(url, callback): callback must be a function", 2)
            end
            if not HOST.http_start then _error("sc.http unavailable", 2) end
            local ok, id = _pcall(HOST.http_start, url, timeout_ms)
            if not ok then _error("sc.http.get: " .. _tostring(id), 2) end
            http_cbs[id] = callback
            return id
        end,
        cancel = function(id)
            if id ~= nil then http_cbs[id] = nil end
        end,
        poll = http_pump,
    }

    -- ------------------------------------------------------------------
    -- sc.perf: host memory / CPU metrics
    -- ------------------------------------------------------------------
    sc.perf = {
        mem_kb = function()
            if HOST.perf_mem then
                local ok, v = _pcall(HOST.perf_mem)
                if ok then return v end
            end
            return 0
        end,
        peak_kb = function()
            if HOST.perf_peak then
                local ok, v = _pcall(HOST.perf_peak)
                if ok then return v end
            end
            return 0
        end,
        reset_peak = function()
            if HOST.perf_reset_peak then _pcall(HOST.perf_reset_peak) end
        end,
        cpu_ms = function()
            return _os.clock() * 1000
        end,
    }

    -- ------------------------------------------------------------------
    -- sc.fs: multi-file filesystem on the computer's Hard Drive.
    -- The tree is stored in a reserved "__scx_fs" key of the drive's save
    -- blob; every mutation merges and persists it (load -> set -> save).
    -- ------------------------------------------------------------------
    local fs_cache = nil
    local function fs_drive_id()
        local list = COMPONENTS["Harddrives"] or {}
        local d = list[1]
        return d and d.id or nil
    end
    local function fs_norm(path)
        if _type(path) ~= "string" or path == "" then return nil end
        if _string.sub(path, 1, 1) ~= "/" then path = "/" .. path end
        local parts = {}
        for seg in _string.gmatch(path, "[^/]+") do
            if seg == ".." then
                if #parts > 0 then _table.remove(parts) end
            elseif seg ~= "." then
                parts[#parts + 1] = seg
            end
        end
        return "/" .. _table.concat(parts, "/")
    end
    local function fs_parent(path)
        local parent = _string.match(path, "^(.*)/[^/]+$")
        if not parent or parent == "" then return "/" end
        return parent
    end
    local function fs_add_parents(st, path)
        local p = fs_parent(path)
        while p and p ~= "/" do
            st.dirs[p] = true
            p = fs_parent(p)
        end
    end
    local function fs_ensure()
        local did = fs_drive_id()
        if not did then return nil, "no hard drive connected" end
        if fs_cache and fs_cache.did == did then return fs_cache end
        local ok, blob = _pcall(do_rpc, "Harddrives", did, "load", {})
        if not ok or _type(blob) ~= "table" then return nil, "hard drive load failed" end
        local files, dirs = {}, {}
        local raw = blob["__scx_fs"]
        if _type(raw) == "table" then
            if _type(raw.files) == "table" then
                for k, v in _pairs(raw.files) do
                    if _type(k) == "string" and _type(v) == "string" then files[k] = v end
                end
            end
            if _type(raw.dirs) == "table" then
                for k, v in _pairs(raw.dirs) do
                    if v and _type(k) == "string" then dirs[k] = true end
                end
            end
        end
        dirs["/"] = true
        fs_cache = { did = did, files = files, dirs = dirs }
        return fs_cache
    end
    local function fs_persist(st)
        local ok, cur = _pcall(do_rpc, "Harddrives", st.did, "load", {})
        local blob = (ok and _type(cur) == "table") and cur or {}
        local dirs = {}
        for k in _pairs(st.dirs) do if k ~= "/" then dirs[k] = true end end
        blob["__scx_fs"] = { files = st.files, dirs = dirs }
        local ok2, err = _pcall(do_rpc, "Harddrives", st.did, "save", { blob })
        if not ok2 then return nil, _tostring(err) end
        return true
    end
    sc.fs = {
        available = function() return fs_drive_id() ~= nil end,
        read = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p then return nil, "bad path" end
            local v = st.files[p]
            if v == nil then return nil, "not found" end
            return v
        end,
        write = function(path, content)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p or p == "/" then return nil, "bad path" end
            if st.dirs[p] then return nil, "is a directory" end
            if _type(content) ~= "string" then content = sc_tostring(content) end
            st.files[p] = content
            fs_add_parents(st, p)
            return fs_persist(st)
        end,
        append = function(path, content)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p or p == "/" then return nil, "bad path" end
            if st.dirs[p] then return nil, "is a directory" end
            if _type(content) ~= "string" then content = sc_tostring(content) end
            st.files[p] = (st.files[p] or "") .. content
            fs_add_parents(st, p)
            return fs_persist(st)
        end,
        exists = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p then return false end
            return st.files[p] ~= nil or st.dirs[p] == true
        end,
        isdir = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            return p ~= nil and st.dirs[p] == true
        end,
        mkdir = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p or p == "/" then return nil, "bad path" end
            if st.files[p] then return nil, "file exists" end
            st.dirs[p] = true
            fs_add_parents(st, p)
            return fs_persist(st)
        end,
        remove = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p or p == "/" then return nil, "bad path" end
            if st.files[p] ~= nil then
                st.files[p] = nil
                return fs_persist(st)
            end
            if st.dirs[p] then
                local prefix = p .. "/"
                for k in _pairs(st.files) do
                    if _string.sub(k, 1, #prefix) == prefix then
                        return nil, "directory not empty"
                    end
                end
                for k in _pairs(st.dirs) do
                    if k ~= p and _string.sub(k, 1, #prefix) == prefix then
                        return nil, "directory not empty"
                    end
                end
                st.dirs[p] = nil
                return fs_persist(st)
            end
            return nil, "not found"
        end,
        list = function(path)
            local st, err = fs_ensure()
            if not st then return nil, err end
            local p = fs_norm(path)
            if not p then return nil, "bad path" end
            if st.files[p] ~= nil then return nil, "not a directory" end
            if not st.dirs[p] then return nil, "not found" end
            local prefix = (p == "/") and "/" or (p .. "/")
            local plen = #prefix
            local seen = {}
            local function add_from(k, isFile)
                if _string.sub(k, 1, plen) ~= prefix then return end
                local rest = _string.sub(k, plen + 1)
                if rest == "" then return end
                local slash = _string.find(rest, "/")
                local name = slash and _string.sub(rest, 1, slash - 1) or rest
                if not seen[name] then
                    seen[name] = isFile and "file" or "dir"
                elseif not slash and isFile then
                    seen[name] = "file"
                end
            end
            for k in _pairs(st.files) do add_from(k, true) end
            for k in _pairs(st.dirs) do add_from(k, false) end
            local out = {}
            for name, typ in _pairs(seen) do
                local full = prefix .. name
                out[#out + 1] = {
                    name = name,
                    type = typ,
                    size = typ == "file" and #(st.files[full] or "") or nil,
                }
            end
            _table.sort(out, function(a, b)
                if a.type ~= b.type then return a.type == "dir" end
                return a.name < b.name
            end)
            return out
        end,
        flush = function()
            local st, err = fs_ensure()
            if not st then return nil, err end
            return fs_persist(st)
        end,
    }

    -- ------------------------------------------------------------------
    -- sc.openUrl(url): open an http(s) URL in the system default browser
    -- (runs on the PC of the world host that runs scx-host).
    -- ------------------------------------------------------------------
    sc.openUrl = function(url)
        if _type(url) ~= "string" then
            _error("sc.openUrl(url): url must be a string", 2)
        end
        if not HOST.open_url then _error("sc.openUrl unavailable", 2) end
        local ok, res = _pcall(HOST.open_url, url)
        if ok then return true end
        return nil, _tostring(res)
    end

    -- ------------------------------------------------------------------
    -- sc.player: built-in media player (video -> display, audio -> Speaker/PC/net)
    -- ------------------------------------------------------------------
    local function player_int(v, name)
        local n = _tonumber(v)
        if n == nil or n ~= n or n == _math.huge or n == -_math.huge then
            _error("sc.player.play: opts." .. name .. " must be an integer >= 1", 3)
        end
        local i = _math.floor(n)
        if i ~= n or i < 1 then
            _error("sc.player.play: opts." .. name .. " must be an integer >= 1", 3)
        end
        return i
    end
    local function player_finite(v)
        local n = _tonumber(v)
        if n == nil or n ~= n or n == _math.huge or n == -_math.huge then
            return nil
        end
        return n
    end
    sc.player = {
        -- play(urlOrVideoId[, { display = displayProxy, speaker = speakerProxy,
        --                       x = 1, y = 1, w = width, h = height,
        --                       volume = 0..1,
        --                       audio = "speaker" | "pc" | "net" | "both" | "none",
        --                       audioDelay = seconds }])
        -- x, y (1-based) and w, h render video into a sub-rectangle of the
        -- display so Lua UI can live around it (default: full display).
        -- audio = "net": local playback on this PC + stream to all clients over
        -- Steam P2P (each client plays it on its own sound card, volume fades
        -- with distance from the display). audioDelay shifts client audio
        -- later; omitted/-1 = automatic.
        play = function(urlOrId, opts)
            if _type(urlOrId) ~= "string" or urlOrId == "" then
                _error("sc.player.play(urlOrId[, opts]): url or video id expected", 2)
            end
            opts = opts or {}
            if _type(opts) ~= "table" then
                _error("sc.player.play: opts must be a table", 2)
            end
            local disp = opts.display or sc.getDisplays()[1]
            if disp == nil then _error("sc.player.play: no display connected", 2) end
            local did = disp.getId()
            local dw, dh = disp.getDimensions()
            local rx = 1
            local ry = 1
            if opts.x ~= nil then rx = player_int(opts.x, "x") end
            if opts.y ~= nil then ry = player_int(opts.y, "y") end
            if rx > dw or ry > dh then
                _error("sc.player.play: opts.x/y out of display bounds", 2)
            end
            local rw = dw - rx + 1
            local rh = dh - ry + 1
            if opts.w ~= nil then rw = player_int(opts.w, "w") end
            if opts.h ~= nil then rh = player_int(opts.h, "h") end
            if rw < 1 or rw > 1024 or rh < 1 or rh > 1024 then
                _error("sc.player.play: opts.w/h must be in 1..1024", 2)
            end
            if rx + rw - 1 > dw or ry + rh - 1 > dh then
                _error("sc.player.play: video rect exceeds display bounds", 2)
            end
            local spk = opts.speaker
            if spk == nil then spk = sc.getSpeakers()[1] end
            local sid = nil
            if spk and spk.getId then sid = spk.getId() end
            local url = urlOrId
            -- Full http(s) URLs, absolute local paths (C:\\..., /...) are
            -- passed through; anything else is treated as a YouTube video id.
            if not _string_find(url, "^https?://")
                and not _string_find(url, "^/")
                and not _string_find(url, "^[a-zA-Z]:[\\/]") then
                url = "https://www.youtube.com/watch?v=" .. url
            end
            if not HOST.player_start then _error("sc.player unavailable", 2) end
            local audio = opts.audio
            if audio == nil then audio = "speaker" end
            if audio ~= "speaker" and audio ~= "pc" and audio ~= "net"
                and audio ~= "both" and audio ~= "none" then
                _error("sc.player.play: opts.audio must be 'speaker', 'pc', 'net', 'both' or 'none'", 2)
            end
            local delay_ms = -1
            if opts.audioDelay ~= nil then
                local d = player_finite(opts.audioDelay)
                if d == nil then _error("sc.player.play: opts.audioDelay must be a number (seconds)", 2) end
                delay_ms = _math.floor(d * 1000 + 0.5)
                if delay_ms < 0 then delay_ms = -1 end
            end
            if opts.volume ~= nil then
                local v = player_finite(opts.volume)
                if v == nil then _error("sc.player.play: opts.volume must be a number (0..1)", 2) end
                if v < 0 then v = 0 elseif v > 1 then v = 1 end
                if HOST.player_set_volume then _pcall(HOST.player_set_volume, v) end
            end
            local ok, res = _pcall(HOST.player_start, url, did, rx, ry, rw, rh, sid, audio, delay_ms)
            if ok then return res end
            return nil, _tostring(res)
        end,
        stop = function()
            if HOST.player_stop then _pcall(HOST.player_stop) end
        end,
        status = function()
            if HOST.player_status then
                local ok, st = _pcall(HOST.player_status)
                if ok then return st end
            end
            return "unavailable"
        end,
        -- pause(): pause playback (stops audio/video pipelines at current position).
        pause = function()
            if not HOST.player_pause then return nil, "unavailable" end
            local ok, res = _pcall(HOST.player_pause, true)
            if ok then return true end
            return nil, _tostring(res)
        end,
        -- resume(): resume paused playback (replays from 0 if ended).
        resume = function()
            if not HOST.player_pause then return nil, "unavailable" end
            local ok, res = _pcall(HOST.player_pause, false)
            if ok then return true end
            return nil, _tostring(res)
        end,
        -- togglePause(): toggle between paused and playing; returns new paused boolean.
        togglePause = function()
            if not HOST.player_pause or not HOST.player_pos then return nil, "unavailable" end
            local okp, info = _pcall(HOST.player_pos)
            local cur = (okp and _type(info) == "table" and info.paused == true)
            local nxt = not cur
            local ok, res = _pcall(HOST.player_pause, nxt)
            if ok then return nxt end
            return nil, _tostring(res)
        end,
        -- isPaused(): returns true when playback is currently paused.
        isPaused = function()
            if not HOST.player_pos then return false end
            local ok, info = _pcall(HOST.player_pos)
            if ok and _type(info) == "table" then return info.paused == true end
            return false
        end,
        -- seek(seconds): jump to an absolute position (>= 0 seconds).
        seek = function(seconds)
            if not HOST.player_seek then return nil, "unavailable" end
            local s = player_finite(seconds)
            if s == nil then return nil, "seconds expected" end
            if s < 0 then s = 0 end
            local ms = _math.floor(s * 1000 + 0.5)
            local ok, res = _pcall(HOST.player_seek, ms)
            if ok then return true end
            return nil, _tostring(res)
        end,
        -- seekBy(deltaSeconds): jump relative to the current position.
        seekBy = function(deltaSeconds)
            if not HOST.player_seek or not HOST.player_pos then return nil, "unavailable" end
            local d = player_finite(deltaSeconds)
            if d == nil then return nil, "deltaSeconds expected" end
            local okp, info = _pcall(HOST.player_pos)
            local cur_ms = (okp and _type(info) == "table" and _tonumber(info.pos)) or 0
            local target_ms = _math.floor(cur_ms + d * 1000 + 0.5)
            if target_ms < 0 then target_ms = 0 end
            local ok, res = _pcall(HOST.player_seek, target_ms)
            if ok then return true end
            return nil, _tostring(res)
        end,
        -- setVolume(v): set session playback volume in 0..1 (multiplied by
        -- distance attenuation in PC/MP audio).
        setVolume = function(v)
            if not HOST.player_set_volume then return nil, "unavailable" end
            local n = player_finite(v)
            if n == nil then return nil, "volume (0..1) expected" end
            if n < 0 then n = 0 elseif n > 1 then n = 1 end
            local ok, res = _pcall(HOST.player_set_volume, n)
            if ok then return true end
            return nil, _tostring(res)
        end,
        -- getVolume(): returns current session volume (0..1, default 1).
        getVolume = function()
            if not HOST.player_get_volume then return 1 end
            local ok, v = _pcall(HOST.player_get_volume)
            if ok and _type(v) == "number" then return v end
            return 1
        end,
        -- getPosition(): returns current playback position in seconds.
        getPosition = function()
            if not HOST.player_pos then return 0 end
            local ok, info = _pcall(HOST.player_pos)
            if ok and _type(info) == "table" then
                return (_tonumber(info.pos) or 0) / 1000
            end
            return 0
        end,
        -- getDuration(): returns total media duration in seconds (0 if unknown).
        getDuration = function()
            if not HOST.player_pos then return 0 end
            local ok, info = _pcall(HOST.player_pos)
            if ok and _type(info) == "table" then
                return (_tonumber(info.dur) or 0) / 1000
            end
            return 0
        end,
        -- getState(): returns { status = str, pos = sec, dur = sec, paused = bool }.
        getState = function()
            if not HOST.player_pos then
                return { status = "unavailable", pos = 0, dur = 0, paused = false }
            end
            local ok, info = _pcall(HOST.player_pos)
            if ok and _type(info) == "table" then
                return {
                    status = _tostring(info.status or "idle"),
                    pos = (_tonumber(info.pos) or 0) / 1000,
                    dur = (_tonumber(info.dur) or 0) / 1000,
                    paused = info.paused == true,
                }
            end
            return { status = "unavailable", pos = 0, dur = 0, paused = false }
        end,
        -- setAudioDelay(seconds): shift client audio later while playing
        -- (negative = back to automatic).
        setAudioDelay = function(seconds)
            if not HOST.player_set_delay then return nil, "unavailable" end
            local d = player_finite(seconds)
            if d == nil then return nil, "seconds expected" end
            local ms = _math.floor(d * 1000 + 0.5)
            if ms < 0 then ms = -1 end
            local ok, res = _pcall(HOST.player_set_delay, ms)
            if ok then return true end
            return nil, _tostring(res)
        end,
    }

    e.__scx_pump = http_pump
    return sc
end

-- ---------------------------------------------------------------- build

env = build_env()
env.sc = build_sc(env)

-- reduced sm table
env.sm = {
    version = 1,
    noise = {
        noise2d = sm_noise2d,
        noise3d = sm_noise3d,
        octaveNoise2d = sm_octave_noise2d,
        octaveNoise3d = sm_octave_noise3d,
    },
    color = { new = function(r, g, b, a) return new_color(r, g, b, a) end },
    uuid = make_uuid_table(),
    vec3 = {
        new = function(x, y, z) return new_vec3(x, y, z) end,
        zero = function() return new_vec3(0, 0, 0) end,
        one = function() return new_vec3(1, 1, 1) end,
    },
    util = {
        clamp = function(v, lo, hi) if v < lo then return lo elseif v > hi then return hi else return v end end,
        lerp = function(a, b, t) return a + (b - a) * t end,
    },
    game = {
        getTick = function()
            if SCX_STATE and SCX_STATE.tick then return SCX_STATE.tick end
            return do_rpc("Computer", 0, "getServerTick", {})
        end,
        getTimeOfDay = function()
            if SCX_STATE and SCX_STATE.time then return SCX_STATE.time end
            return do_rpc("Computer", 0, "getTimeOfDay", {})
        end,
    },
    json = {
        open = function(path)
            if _type(path) == "string" and HOST.json_file then
                local okf, resf = _pcall(HOST.json_file, path)
                if okf and resf ~= nil then return resf end
            end
            return do_rpc("Computer", 0, "jsonOpen", { path })
        end,
        parseJsonString = function(s)
            if _type(s) == "string" and HOST.json_parse then
                local okp, resp = _pcall(HOST.json_parse, s)
                if okp and resp ~= nil then return resp end
            end
            return do_rpc("Computer", 0, "jsonParse", { s })
        end,
    },
}

env._ENV = env
env._G = env
env.__build = nil

return env
