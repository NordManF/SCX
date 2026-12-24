-- ============================================================================
-- SCX HTTPS library — reusable async HTTP(S) client on top of sc.http.
-- Independent of YouTube / media player: usable by SC-OS Browser for any task.
--
-- Low-level host API: sc.http.get(url, callback[, timeout_ms])
--   callback(ok, status, body_or_err)
--   body is a binary-safe Lua string (text, JSON, JPEG, etc.)
--
-- Module API (returned table):
--   HTTPS.get(url, cb, opts)         cb(ok, status, body, err)
--   HTTPS.getText(url, cb, opts)     alias for get()
--   HTTPS.getJson(url, cb, opts)     cb(ok, data_table, status, err)
--   HTTPS.cancel(id)                 cancel a pending callback
--   HTTPS.encode(str)                URL-encode a string
--   HTTPS.buildQuery(table)          "a=1&b=2" (sorted keys, URL-encoded)
--   opts = { timeout = ms }
-- ============================================================================

local HTTPS = {}

function HTTPS.encode(s)
  return (tostring(s):gsub("[^%w%-_%.~]", function(c)
    return string.format("%%%02X", string.byte(c))
  end))
end

function HTTPS.buildQuery(params)
  local parts = {}
  if type(params) == "table" then
    for k, v in pairs(params) do
      parts[#parts + 1] = HTTPS.encode(k) .. "=" .. HTTPS.encode(v)
    end
  end
  table.sort(parts)
  return table.concat(parts, "&")
end

-- opts = { timeout = ms } (default 15000)
function HTTPS.get(url, callback, opts)
  if type(url) ~= "string" or url == "" then
    error("HTTPS.get(url, callback, opts): url must be a non-empty string", 2)
  end
  if type(callback) ~= "function" then
    error("HTTPS.get(url, callback, opts): callback must be a function", 2)
  end
  if not sc.http then
    error("sc.http is not available", 2)
  end
  opts = opts or {}
  local timeout = opts.timeout or opts.timeout_ms or 15000
  return sc.http.get(url, function(ok, status, body)
    callback(ok, status, ok and body or nil, (not ok) and tostring(body) or nil)
  end, timeout)
end

HTTPS.getText = HTTPS.get

-- Parses the response as JSON via sc.json.toTable (host JSON parser).
function HTTPS.getJson(url, callback, opts)
  return HTTPS.get(url, function(ok, status, body, err)
    if not ok then
      callback(false, nil, status, err)
      return
    end
    local okj, data = pcall(sc.json.toTable, body)
    if not okj or type(data) ~= "table" then
      callback(false, nil, status, "invalid JSON response")
      return
    end
    callback(true, data, status, nil)
  end, opts)
end

function HTTPS.cancel(id)
  if sc.http and sc.http.cancel then sc.http.cancel(id) end
end

-- Manual pump (normally the host pumps HTTP responses automatically before
-- every onUpdate; exposed for advanced use inside tight loops).
function HTTPS.poll()
  if sc.http and sc.http.poll then sc.http.poll() end
end

return HTTPS
