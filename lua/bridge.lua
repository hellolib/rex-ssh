-- rex-ssh rex bridge: runs inside `rex do` (detached by lua/init.lua) and
-- translates Unix-socket JSON requests from the Rust panel into Rex API calls.
--
-- Request:  {"id": "...", "method": "...", "params": {...}}
-- Response: {"id": "...", "ok": true, "result": {...}}
--           {"id": "...", "ok": false, "error": "..."}

local A = rex.args or {}

local function arg(name, default)
  local v = A[name]
  if v == nil or v == "" then
    return default
  end
  return v
end

local sock = arg("sock", "")
local session_id = arg("session_id", "")
local window_id = arg("window_id", "")
local client_id = arg("client_id", "")
local panel_bin = arg("panel_bin", "")
local setup_json = arg("setup_json", "{}")
local home = arg("home", "/tmp")

local helper = nil
local stdout_buf = ""
local closing = false
local seen_panel = false
local panel_misses = 0
local startup_ticks = 0
local panel_block_id = arg("panel_block_id", "")
local pending_close = nil

local function log(msg)
  pcall(rex.log, "rex-ssh bridge: " .. tostring(msg))
end

local function trim(s)
  if type(s) ~= "string" then
    return ""
  end
  return (s:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function read_file(path)
  local f = io.open(path, "r")
  if not f then
    return nil
  end
  local content = f:read("*a")
  f:close()
  return content
end

local function current_endpoint()
  local status = rex.call("server.status", {})
  if type(status) ~= "table" or type(status.listeners) ~= "table" then
    return ""
  end
  local fallback
  for _, listener in ipairs(status.listeners) do
    local ep = listener.endpoint
    if type(ep) == "string" and ep:match("^unix://") then
      if listener.primary then
        return ep
      end
      if not fallback then
        fallback = ep
      end
    end
  end
  return fallback or ""
end

local function list_sessions()
  local res = rex.call("session.list", {})
  if type(res) == "table" and type(res.sessions) == "table" then
    return res.sessions
  end
  return {}
end

local function get_view(sid)
  local view = rex.call("session.view", { session_id = sid })
  if type(view) == "table" then
    return view
  end
  return nil
end

local function find_window(view, window_id)
  if not view or not window_id or window_id == "" then
    return nil
  end
  for _, w in ipairs(view.windows or {}) do
    if w.window_id == window_id then
      return w
    end
  end
  return nil
end

local function find_block(view, block_id)
  if not view or not block_id or block_id == "" then
    return nil
  end
  for _, w in ipairs(view.windows or {}) do
    for _, layer in ipairs(w.layers or {}) do
      for _, b in ipairs(layer.blocks or {}) do
        if b.block_id == block_id then
          return {
            block_id = b.block_id,
            layer_id = layer.layer_id,
            window_id = w.window_id,
            kind = layer.kind,
            window = w,
          }
        end
      end
    end
  end
  return nil
end

local function find_panel(view)
  if not view then
    return nil
  end
  if panel_block_id ~= "" then
    local found = find_block(view, panel_block_id)
    if found then
      return found
    end
  end
  for _, w in ipairs(view.windows or {}) do
    if window_id == "" or w.window_id == window_id then
      for _, layer in ipairs(w.layers or {}) do
        for _, b in ipairs(layer.blocks or {}) do
          if b.label == "rex-ssh" and b.creator_name == "com.superlogical.terminal" then
            panel_block_id = b.block_id
            return {
              block_id = b.block_id,
              layer_id = layer.layer_id,
              window_id = w.window_id,
              kind = layer.kind,
              window = w,
            }
          end
        end
      end
    end
  end
  return nil
end

local function close_panel_info(info)
  if not info then
    return true
  end
  if info.kind == "floating" and info.layer_id then
    local ok, err = rex.call("session.close_layer", {
      session_id = session_id,
      layer_id = info.layer_id,
    })
    if not ok then
      log("close_layer failed: " .. tostring(err))
      return false
    end
    return true
  end
  local ok, err = rex.call("block.close", {
    session_id = session_id,
    block_id = info.block_id,
  })
  if not ok then
    log("block.close failed: " .. tostring(err))
    return false
  end
  return true
end

local function terminal_layout(alias, env, label)
  local block_env = {}
  if type(env) == "table" then
    for k, v in pairs(env) do
      block_env[tostring(k)] = tostring(v)
    end
  end
  return rex.layout.block{
    flavor = "com.superlogical.terminal.shell",
    label = label or alias,
    options = {
      cwd = home,
      command = { "ssh", alias },
      env = block_env,
    },
  }
end

local function panel_layout()
  return rex.layout.block{
    flavor = "com.superlogical.terminal.shell",
    label = "rex-ssh",
    options = {
      cwd = home,
      command = { panel_bin, "panel", "--socket", sock },
      env = { REX_SSH_SETUP = setup_json },
    },
  }
end

local function unique_session_label(base)
  local taken = {}
  for _, s in ipairs(list_sessions()) do
    if type(s.label) == "string" then
      taken[s.label] = true
    end
  end
  if not taken[base] then
    return base
  end
  local n = 2
  while taken[base .. "-" .. n] do
    n = n + 1
  end
  return base .. "-" .. n
end

local function find_session_by_label(label)
  for _, s in ipairs(list_sessions()) do
    if s.label == label then
      return s
    end
  end
  return nil
end

local function create_session_with_window(label, window_label, layout)
  local created, err = rex.call("session.create", {
    label = label,
    initial_windows = {
      { window_label = window_label, layout = layout },
    },
  })
  if type(created) ~= "table" then
    return nil, nil, err or "session.create failed"
  end
  local window_id = nil
  if type(created.initial_windows) == "table" and created.initial_windows[1] then
    window_id = created.initial_windows[1].window_id
  end
  if not window_id then
    -- Fall back to creating a window explicitly.
    local nw, nwerr = rex.call("session.new_window", {
      session_id = created.session_id,
      window_label = window_label,
      layout = layout,
      focus = true,
    })
    if type(nw) ~= "table" then
      return created.session_id, nil, nwerr or "session.new_window failed"
    end
    window_id = nw.window_id
  end
  return created.session_id, window_id, nil
end

local function select_session(target_sid, window_id)
  if client_id == "" then
    return false, "missing client id"
  end
  local ok, err = rex.call("client.perform", {
    client_id = client_id,
    action = "session.select",
    args = { session_id = target_sid, window_id = window_id },
  })
  if not ok then
    return false, err or "client.perform failed"
  end
  return true, nil
end

local actions = {}

function actions.ping()
  return { pong = true }
end

function actions.health()
  return {
    ok = true,
    session_id = session_id,
    window_id = window_id,
    panel_block_id = panel_block_id,
    client_id = client_id,
  }
end

function actions.open_host(params)
  local alias = params.alias
  if type(alias) ~= "string" or alias == "" then
    return nil, "alias is required"
  end
  local open_mode = params.open_mode or "tab"
  if open_mode ~= "tab" and open_mode ~= "session" then
    open_mode = "tab"
  end
  local tab_session = params.tab_session or "current"
  local layout = terminal_layout(alias, params.env, alias)
  local target_sid, window_id, err
  local needs_select = false

  if open_mode == "session" then
    local name = unique_session_label("rex-ssh:" .. alias)
    target_sid, window_id, err = create_session_with_window(name, alias, layout)
    if not target_sid or not window_id then
      return nil, err or "failed to create session"
    end
    needs_select = true
  else
    if tab_session == "" or tab_session == "current" then
      target_sid = session_id
    elseif tab_session == "ssh" then
      local existing = find_session_by_label("rex-ssh")
      if existing then
        target_sid = existing.session_id
      else
        target_sid, window_id, err = create_session_with_window("rex-ssh", alias, layout)
        if not target_sid or not window_id then
          return nil, err or "failed to create ssh session"
        end
        needs_select = target_sid ~= session_id
      end
    else
      local existing = find_session_by_label(tab_session)
      if not existing then
        return nil, "session not found: " .. tostring(tab_session)
      end
      target_sid = existing.session_id
    end
    if not window_id then
      local nw, nwerr = rex.call("session.new_window", {
        session_id = target_sid,
        window_label = alias,
        layout = layout,
        focus = true,
      })
      if type(nw) ~= "table" then
        return nil, nwerr or "session.new_window failed"
      end
      window_id = nw.window_id
    end
    needs_select = target_sid ~= session_id
  end

  local warning = nil
  if needs_select then
    local selected, sel_err = select_session(target_sid, window_id)
    if not selected then
      warning = "已在目标 session 打开，但无法自动切换：请在 Rex 设置中开启 Remote Control 后重试（" .. tostring(sel_err) .. "）"
    end
  end

  return {
    session_id = target_sid,
    window_id = window_id,
    endpoint = current_endpoint(),
    warning = warning,
  }
end

function actions.jump(params)
  local ep = params.server_endpoint or ""
  local target_sid = params.session_id or ""
  local target_window = params.window_id or ""
  if target_sid == "" or target_window == "" then
    return nil, "最近位置信息不完整"
  end
  local my_ep = current_endpoint()
  if ep ~= "" and my_ep ~= "" and ep ~= my_ep then
    return nil, "该记录属于另一个 Rex server，无法跳转"
  end
  local view = get_view(target_sid)
  if not view then
    return nil, "上次的会话已结束，请重新连接"
  end
  if not find_window(view, target_window) then
    return nil, "上次的窗口已关闭，请重新连接"
  end
  if target_sid == session_id then
    local ok, err = rex.call("session.focus_window", {
      session_id = target_sid,
      window_id = target_window,
    })
    if not ok then
      return nil, err or "focus_window failed"
    end
    return { ok = true }
  end
  local selected, sel_err = select_session(target_sid, target_window)
  if not selected then
    return {
      ok = true,
      warning = "会话存在，但无法自动切换：请在 Rex 设置中开启 Remote Control 后重试（" .. tostring(sel_err) .. "）",
    }
  end
  return { ok = true }
end

function actions.check_location(params)
  local ep = params.server_endpoint or ""
  local target_sid = params.session_id or ""
  local target_window = params.window_id or ""
  if target_sid == "" or target_window == "" then
    return { alive = false }
  end
  local my_ep = current_endpoint()
  if ep ~= "" and my_ep ~= "" and ep ~= my_ep then
    return { alive = false, reason = "other_server" }
  end
  local view = get_view(target_sid)
  if not view then
    return { alive = false, reason = "session_closed" }
  end
  local window = find_window(view, target_window)
  if not window then
    return { alive = false, reason = "window_closed" }
  end
  return { alive = true }
end

function actions.switch_layout(params)
  local layout = params.layout or "sidecar"
  if layout ~= "sidecar" and layout ~= "overlay" then
    return nil, "invalid layout: " .. tostring(layout)
  end
  local ratio = tonumber(params.ratio) or 0.25
  if ratio < 0.05 then
    ratio = 0.05
  end
  if ratio > 0.9 then
    ratio = 0.9
  end

  local view = get_view(session_id)
  local old = find_panel(view)
  local old_id = old and old.block_id or nil
  local anchor_id = nil
  if old then
    -- Choose an anchor block in the old panel's window (excluding the panel).
    local w = old.window or find_window(view, old.window_id)
    if w then
      if w.focused_block_id and w.focused_block_id ~= old_id then
        anchor_id = w.focused_block_id
      end
      if not anchor_id then
        for _, layer in ipairs(w.layers or {}) do
          for _, b in ipairs(layer.blocks or {}) do
            if b.block_id ~= old_id then
              anchor_id = b.block_id
              break
            end
          end
          if anchor_id then
            break
          end
        end
      end
    end
  end

  local new_layout = panel_layout()
  local created, err
  if layout == "overlay" then
    created, err = rex.call("session.new_layer", {
      session_id = session_id,
      bounds = { 0.04, 0.06, 0.92, 0.86 },
      focus = true,
      layout = new_layout,
    })
  else
    local p = {
      session_id = session_id,
      direction = "horizontal",
      side = "before",
      ratio = ratio,
      focus = true,
      layout = new_layout,
    }
    if anchor_id then
      p.anchor_id = anchor_id
    end
    created, err = rex.call("session.new_split", p)
  end
  if type(created) ~= "table" or type(created.block_ids) ~= "table" or not created.block_ids[1] then
    return nil, err or "failed to create panel"
  end
  local new_id = created.block_ids[1]
  panel_block_id = new_id
  if old then
    -- Let the old panel receive this response before closing its block.
    pending_close = { info = old, ticks = 1 }
  end
  return { ok = true, layout = layout, panel_block_id = new_id }
end

function actions.close_panel()
  local view = get_view(session_id)
  local info = find_panel(view)
  if info then
    close_panel_info(info)
  end
  closing = true
  return { ok = true }
end

function actions.shutdown()
  closing = true
  return { ok = true }
end

local function send_response(line)
  if helper then
    local ok, err = pcall(function()
      helper:write(line .. "\n")
    end)
    if not ok then
      log("write response failed: " .. tostring(err))
    end
  end
end

local function dispatch(req)
  local method = req.method
  if type(method) ~= "string" then
    return { id = req.id, ok = false, error = "method is required" }
  end
  local handler = actions[method]
  if not handler then
    return { id = req.id, ok = false, error = "unknown method: " .. method }
  end
  local params = req.params
  if type(params) ~= "table" then
    params = {}
  end
  local ok, result, err = pcall(handler, params)
  if not ok then
    return { id = req.id, ok = false, error = tostring(result) }
  end
  if err then
    return { id = req.id, ok = false, error = tostring(err) }
  end
  return { id = req.id, ok = true, result = result or {} }
end

local function on_helper_stdout(chunk)
  if type(chunk) ~= "string" then
    return
  end
  stdout_buf = stdout_buf .. chunk
  while true do
    local nl = stdout_buf:find("\n", 1, true)
    if not nl then
      break
    end
    local line = stdout_buf:sub(1, nl - 1)
    stdout_buf = stdout_buf:sub(nl + 1)
    line = trim(line)
    if line ~= "" then
      local ok, req = pcall(rex.json.decode, line)
      if ok and type(req) == "table" then
        local resp = dispatch(req)
        local enc_ok, encoded = pcall(rex.json.encode, resp)
        if enc_ok then
          send_response(encoded)
        else
          log("encode response failed: " .. tostring(encoded))
        end
      else
        log("invalid request JSON from helper: " .. line)
      end
    end
  end
end

local function on_helper_stderr(chunk)
  if type(chunk) == "string" and chunk ~= "" then
    log("helper stderr: " .. trim(chunk))
  end
end

local function helper_pid()
  if helper and helper.pid then
    local ok, p = pcall(function()
      return helper:pid()
    end)
    if ok and p then
      return p
    end
  end
  local content = read_file(sock .. ".pid")
  if content then
    return tonumber(trim(content))
  end
  return nil
end

local function cleanup()
  if helper and helper.kill then
    pcall(function()
      helper:kill()
    end)
  end
  pcall(os.remove, sock)
  pcall(os.remove, sock .. ".pid")
end

local function tick()
  if closing then
    cleanup()
    rex.stop(0)
    return
  end
  local pid = helper_pid()
  if pid then
    local r = rex.exec({ "kill", "-0", tostring(pid) })
    if not r or not r.ok then
      log("helper process is gone; exiting")
      cleanup()
      rex.stop(2)
      return
    end
  end
  if pending_close then
    pending_close.ticks = pending_close.ticks - 1
    if pending_close.ticks <= 0 then
      local info = pending_close.info
      pending_close = nil
      close_panel_info(info)
    end
  end
  local view = get_view(session_id)
  local info = find_panel(view)
  if info then
    seen_panel = true
    panel_misses = 0
  elseif seen_panel then
    panel_misses = panel_misses + 1
    if panel_misses >= 2 then
      log("panel block is gone; exiting")
      cleanup()
      rex.stop(0)
      return
    end
  else
    startup_ticks = startup_ticks + 1
    if startup_ticks >= 40 then
      log("panel never appeared; exiting")
      cleanup()
      rex.stop(0)
      return
    end
  end
end

if sock == "" or session_id == "" or panel_bin == "" then
  rex.log("rex-ssh bridge: missing required arguments (sock/session_id/panel_bin)")
  rex.stop(2)
  return
end

local started, h_or_err = pcall(function()
  return rex.exec.start({ panel_bin, "bridge-helper", sock }, {
    stdin = true,
    cwd = home,
    stdout = on_helper_stdout,
    stderr = on_helper_stderr,
  })
end)
if not started or not h_or_err then
  rex.log("rex-ssh bridge: failed to start helper: " .. tostring(h_or_err))
  rex.stop(2)
  return
end
helper = h_or_err

rex.every(0.5, tick)
