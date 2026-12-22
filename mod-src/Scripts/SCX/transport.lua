-- SCX TCP transport (LuaJIT ffi + Winsock), derived from the proven
-- SC-Bridge transport_ffi.lua. Adds a wall-clock bounded wait using
-- GetTickCount64 + select(timeout) so the game-side pump never busy-waits.
--
-- API:
--   M.available, M.err
--   M.init(host, port)            -> ok, err
--   M.is_open()                   -> bool
--   M.close()
--   M.send_frame(ftype, data)     -> ok, err
--   M.recv_frame()                -> ftype, data | nil | nil, err
--   M.wait_frame(timeout_ms)      -> ftype, data | nil, err ("timeout"/"eof"/...)
-- Frame: [u32 BE payload len][u8 type][payload]

local M = { available = false, err = nil }
SCX_TRANSPORT_MODULE = M

local MAX_FRAME = 64 * 1024 * 1024
local RX_CAP0 = 64 * 1024
local RX_CAP_MAX = MAX_FRAME + 64

local ffi, ws2 = nil, nil
local sock = nil
local rbuf, rxcap, rxend, rxstart = nil, 0, 0, 0

local okload, why = pcall(function()
  ffi = require("ffi")
  ws2 = ffi.load("ws2_32")
end)
if not okload then
  M.err = "ffi unavailable: " .. tostring(why)
  return nil, M.err
end

local CDEF = [[
typedef unsigned long long SB_SOCKET;
typedef struct {
  unsigned short sb_family;
  unsigned short sb_port;
  unsigned char  sb_addr[4];
  char           sb_zero[8];
} SB_SIN;
typedef struct { int count; unsigned long long array[64]; } SB_FDSET;
typedef struct { long tv_sec; long tv_usec; } SB_TV;
int  WSAStartup(unsigned short versionRequested, char* wsaData);
int  WSAGetLastError();
SB_SOCKET socket(int af, int type, int protocol);
int  connect(SB_SOCKET s, SB_SIN* name, int namelen);
int  send(SB_SOCKET s, const char* buf, int len, int flags);
int  recv(SB_SOCKET s, char* buf, int len, int flags);
int  closesocket(SB_SOCKET s);
int  select(int nfds, SB_FDSET* readfds, SB_FDSET* writefds,
            SB_FDSET* exceptfds, SB_TV* timeout);
]]
local okcdef, cerr = pcall(function() ffi.cdef(CDEF) end)
if not okcdef then
  M.err = "ffi.cdef failed: " .. tostring(cerr)
  return nil, M.err
end
pcall(ffi.cdef, [[
unsigned long long GetTickCount64();
]])
local k32 = nil
pcall(function() k32 = ffi.load("kernel32") end)

local wsaBuf = ffi.new("char[600]")
local rc = ws2.WSAStartup(0x0202, wsaBuf)
if rc ~= 0 then
  M.err = "WSAStartup failed rc=" .. tostring(rc)
  return nil, M.err
end
M.available = true

local function now_ms()
  if k32 and k32.GetTickCount64 then
    return tonumber(k32.GetTickCount64())
  end
  return math.floor(os.clock() * 1000)
end

function M.now_ms() return now_ms() end

local function detach()
  if sock then
    ws2.closesocket(sock)
    sock = nil
  end
end

function M.is_open() return sock ~= nil end

function M.close()
  detach()
  rbuf, rxcap, rxend, rxstart = nil, 0, 0, 0
end

local function parse_ipv4(host)
  if host == "localhost" then host = "127.0.0.1" end
  local a, b, c, d = host:match("^(%d+)%.(%d+)%.(%d+)%.(%d+)$")
  if not a then return nil end
  a, b, c, d = tonumber(a), tonumber(b), tonumber(c), tonumber(d)
  if a > 255 or b > 255 or c > 255 or d > 255 then return nil end
  return a, b, c, d
end

function M.init(host, port)
  if sock then return true end
  if not M.available then return nil, M.err or "unavailable" end
  host = host or "127.0.0.1"
  port = tonumber(port) or 8767
  if port < 1 or port > 65535 then return nil, "bad port: " .. tostring(port) end
  local a, b, c, d = parse_ipv4(host)
  if not a then return nil, "host must be an IPv4 dotted address: " .. tostring(host) end

  local s = ws2.socket(2, 1, 0)
  local invalid = ffi.cast("SB_SOCKET", -1)
  if s == nil or s == invalid then
    return nil, "socket() failed err=" .. tostring(ws2.WSAGetLastError())
  end
  local sin = ffi.new("SB_SIN")
  sin.sb_family = 2
  sin.sb_port = (port % 256) * 256 + math.floor(port / 256) % 256
  sin.sb_addr[0], sin.sb_addr[1], sin.sb_addr[2], sin.sb_addr[3] = a, b, c, d

  rc = ws2.connect(s, sin, 16)
  if rc ~= 0 then
    local e = ws2.WSAGetLastError()
    ws2.closesocket(s)
    return nil, "connect failed err=" .. tostring(e)
  end
  sock = s
  rbuf = ffi.new("char[?]", RX_CAP0)
  rxcap = RX_CAP0
  rxend, rxstart = 0, 0
  return true
end

function M.send_bytes(data)
  if not sock then return nil, "not connected" end
  local n = #data
  if n == 0 then return true end
  local ptr = ffi.cast("const char*", data)
  local off = 0
  while off < n do
    local k = ws2.send(sock, ptr + off, n - off, 0)
    if k > 0 then
      off = off + k
    elseif k == 0 then
      detach()
      return nil, "send: peer closed"
    else
      local e = ws2.WSAGetLastError()
      detach()
      return nil, "send failed err=" .. tostring(e)
    end
  end
  return true
end

function M.send_frame(ftype, data)
  if not sock then return nil, "not connected" end
  data = data or ""
  local n = #data + 1
  if n > MAX_FRAME then return nil, "frame too large: " .. n end
  local b0 = math.floor(n / 16777216) % 256
  local b1 = math.floor(n / 65536) % 256
  local b2 = math.floor(n / 256) % 256
  local b3 = n % 256
  local okk, serr = M.send_bytes(string.char(b0, b1, b2, b3, ftype))
  if not okk then return nil, serr end
  if #data == 0 then return true end
  return M.send_bytes(data)
end

local function grow_rx(need)
  if rxend + need <= rxcap then return true end
  if rxstart > 0 then
    local live = rxend - rxstart
    local nb = ffi.new("char[?]", math.max(rxcap, live + need))
    if live > 0 then ffi.copy(nb, rbuf + rxstart, live) end
    rbuf, rxend, rxstart = nb, live, 0
    rxcap = #nb
  end
  if rxend + need <= rxcap then return true end
  local want = rxend + need
  local cap = rxcap
  while cap < want and cap < RX_CAP_MAX do cap = cap * 2 end
  if want > RX_CAP_MAX then return false end
  local nb = ffi.new("char[?]", cap)
  if rxend > 0 then ffi.copy(nb, rbuf, rxend) end
  rbuf = nb
  rxcap = cap
  return true
end

function M.recv_frame()
  if not rbuf then return nil end
  if rxend - rxstart < 4 then return nil end
  local p = rxstart
  local n = (rbuf[p] % 256) * 16777216 + (rbuf[p + 1] % 256) * 65536
          + (rbuf[p + 2] % 256) * 256 + (rbuf[p + 3] % 256)
  if n > MAX_FRAME then
    M.close()
    return nil, "protocol: frame too large (" .. n .. ")"
  end
  if n < 1 then
    M.close()
    return nil, "protocol: empty frame"
  end
  if rxend < p + 4 + n then return nil end
  local ftype = rbuf[p + 4] % 256
  local data = ffi.string(rbuf + p + 5, n - 1)
  rxstart = p + 4 + n
  if rxstart == rxend then rxstart, rxend = 0, 0 end
  return ftype, data
end

-- Wait up to timeout_ms for one complete frame. Never busy-waits:
-- select() sleeps until readable or the remaining timeout expires.
function M.wait_frame(timeout_ms)
  if not sock then return nil, "not connected" end
  local deadline = now_ms() + (timeout_ms or 50)
  while true do
    local ft, data = M.recv_frame()
    if ft ~= nil then return ft, data end
    if data ~= nil then return nil, data end -- protocol error
    local rem = deadline - now_ms()
    if rem <= 0 then return nil, "timeout" end
    local tv = ffi.new("SB_TV")
    if rem >= 1000 then
      tv.tv_sec = math.floor(rem / 1000)
      tv.tv_usec = (rem % 1000) * 1000
    else
      tv.tv_sec = 0
      tv.tv_usec = rem * 1000
    end
    local fds = ffi.new("SB_FDSET")
    fds.count = 1
    fds.array[0] = sock
    local r = ws2.select(0, fds, nil, nil, tv)
    if r < 0 then
      local e = ws2.WSAGetLastError()
      M.close()
      return nil, "select error err=" .. tostring(e)
    elseif r == 0 then
      return nil, "timeout"
    end
    if not grow_rx(16384) then
      M.close()
      return nil, "rx buffer exhausted"
    end
    local k = ws2.recv(sock, rbuf + rxend, rxcap - rxend, 0)
    if k > 0 then
      rxend = rxend + k
    elseif k == 0 then
      detach()
      return nil, "eof"
    else
      local e = ws2.WSAGetLastError()
      if e ~= 10035 then
        M.close()
        return nil, "recv error err=" .. tostring(e)
      end
    end
  end
end

return M
