-- The key log: every finished key chord goes to keylog.txt in the config
-- directory, one short line each. :keystats tells which bindings get used
-- and which never are; :worktime how long each document was worked on.
--
-- A line `@ DATE DOCUMENT` starts each day and each change of document
-- (`-` for none). Under it, a chord is `TIME MODE KEYS [BINDING...] [*N]`:
-- MODE is the one-letter code of the mode it started in (see CODES), and
-- the bindings it ran are listed as `MODE:KEYS` only when they are not just
-- its own keys in its own mode, a count left out; `-` says it ran none.
-- `*N` says the same chord came N times in a row within the minute. Typed
-- text is never written, only how much of it there was: `TIME MODE +N`.

local BREAK = 5 * 60 -- seconds without a key that end a stretch of work

local CODES = {
  any = "a",
  normal = "n",
  timing = "t",
  visual = "v",
  op_pending = "p",
  command_line = "c",
  text_normal = "N",
  text_insert = "I",
  text_visual = "V",
  text_operator = "O",
  overlay = "o",
}
local MODES = {}
for mode, code in pairs(CODES) do
  MODES[code] = mode
end

local HEADER = [[
# keylog: one line per finished key chord
# @ DATE DOCUMENT           starts each day and each change of document
# TIME MODE KEYS            a chord that ran the binding of its own keys
# TIME MODE KEYS MODE:KEYS  the bindings it ran, when they are others
# TIME MODE KEYS -          a chord that ran nothing
# TIME MODE KEYS ... *N     the same chord N times in a row
# TIME MODE +N              N characters typed
# modes: a any, n normal, t timing, v visual, p op_pending,
#   c command_line, N text_normal, I text_insert, V text_visual,
#   O text_operator, o overlay
]]

local path = moosub.config_dir ~= "" and moosub.config_dir .. "/keylog.txt" or nil

-- the log, opened by the first key: false when it can't be
local log
-- the date and document of the last `@` line this editor wrote
local day, document
-- the last line this editor wrote, kept to count the next one into it
local last

local function open_log()
  if log == nil then
    -- not "a": a repeat rewrites the last line, which appending can't
    log = io.open(path, "r+")
    if not log then
      log = io.open(path, "w+")
      if log then log:write(HEADER) end
    end
    log = log or false
  end
  return log
end

local function append(text)
  local pos = log:seek("end")
  log:write(text, "\n")
  log:flush()
  return pos
end

local function render(line)
  if line.typed then
    return ("%s %s +%d"):format(line.time, line.body, line.count)
  end
  return line.time .. " " .. line.body .. (line.count > 1 and " *" .. line.count or "")
end

-- Counts `amount` more into the last line, if it is still the file's last
-- (another editor may have written since).
local function count_in(amount)
  if log:seek("end") ~= last.pos + last.len then return false end
  last.count = last.count + amount
  local text = render(last)
  log:seek("set", last.pos)
  log:write(text, "\n")
  log:flush()
  last.len = #text + 1
  return true
end

-- The keys without a leading count: what a binding of them is bound to.
local function uncounted(keys)
  return (keys:gsub("^[1-9]%d*", "", 1))
end

local function bindings_of(press)
  local bindings = press.bindings
  if #bindings == 0 then return " -" end
  if #bindings == 1 and bindings[1].mode == press.mode and bindings[1].keys == uncounted(press.keys) then
    return ""
  end
  local fields = {}
  for _, binding in ipairs(bindings) do
    fields[#fields + 1] = (CODES[binding.mode] or binding.mode) .. ":" .. binding.keys
  end
  return " " .. table.concat(fields, " ")
end

if path then
  moosub.on("key", function(press)
    if not open_log() then return end
    local date, time = os.date("%Y-%m-%d"), os.date("%H:%M:%S")
    local file = press.document or "-"
    if date ~= day or file ~= document then
      append(("@ %s %s"):format(date, file))
      day, document, last = date, file, nil
    end
    local mode = CODES[press.mode] or press.mode
    local typed = press.keys == "" and #press.bindings == 0
    local body = typed and mode or mode .. " " .. press.keys .. bindings_of(press)
    local amount = typed and press.typed or 1
    if last and last.typed == typed and last.body == body and last.time:sub(1, 5) == time:sub(1, 5) then
      if count_in(amount) then return end
    end
    last = { time = time, body = body, typed = typed, count = amount }
    local text = render(last)
    last.pos = append(text)
    last.len = #text + 1
  end)
end

-- The bindings a chord line lists, as `mode keys` strings, how many
-- times it came, and its own `mode keys` when it ran nothing. `code` is
-- its mode's code, `rest` what follows it.
local function chord_of(code, rest)
  local fields = {}
  for field in rest:gmatch("%S+") do
    fields[#fields + 1] = field
  end
  local bindings, count, listed, failed = {}, 1, false, nil
  for k = 2, #fields do
    local field = fields[k]
    local repeats = field:match("^%*(%d+)$")
    local binding_code, binding_keys = field:match("^(%a+):(.+)$")
    if repeats then
      count = tonumber(repeats)
    elseif binding_code then
      bindings[#bindings + 1] = (MODES[binding_code] or binding_code) .. " " .. binding_keys
      listed = true
    elseif field == "-" then
      listed = true
      failed = (MODES[code] or code) .. " " .. fields[1]
    end
  end
  if not listed and fields[1] then
    bindings[1] = (MODES[code] or code) .. " " .. uncounted(fields[1])
  end
  return bindings, count, failed
end

-- Calls `each(time, document, bindings, count, failed)` for every chord
-- and typing line of the log: `time` in seconds, `bindings` as `mode keys`
-- strings, `count` how many times the line's chord came, `failed` the
-- chord's own `mode keys` when it ran no binding.
local function read_log(each)
  if not path then moosub.fail("No key log: the editor has no config directory") end
  local file = io.open(path, "r")
  if not file then moosub.fail("No key log yet: " .. path) end
  local date, current
  for line in file:lines() do
    local y, mo, d, name = line:match("^@ (%d+)-(%d+)-(%d+) (.*)$")
    if y then
      date, current = { year = y, month = mo, day = d }, name
    else
      local h, mi, s, code, rest = line:match("^(%d%d):(%d%d):(%d%d) (%S+) (.*)$")
      if h and date then
        local time = os.time { year = date.year, month = date.month, day = date.day, hour = h, min = mi, sec = s }
        if rest:sub(1, 1) == "+" then
          each(time, current, {}, 1)
        else
          each(time, current, chord_of(code, rest))
        end
      end
    end
  end
  file:close()
end

-- :keystats: the keys that ran nothing, then each binding with how often
-- the log saw it, the most used first, then the ones never used.
moosub.command {
  name = "keystats",
  description = "list the keys that ran nothing, then the key bindings by use, the unused last",
  args = {},
  run = function(cx)
    local counts, fails = {}, {}
    read_log(function(_, _, bindings, count, failed)
      for _, binding in ipairs(bindings) do
        counts[binding] = (counts[binding] or 0) + count
      end
      if failed then fails[failed] = (fails[failed] or 0) + count end
    end)
    local failed = {}
    for keys, count in pairs(fails) do
      local mode, chord = keys:match("^(%S+) (.*)$")
      failed[#failed + 1] = { count = count, text = ("%s  %s  (nothing)"):format(mode, chord) }
    end
    table.sort(failed, function(a, b)
      if a.count ~= b.count then return a.count > b.count end
      return a.text < b.text
    end)
    local used, unused = {}, {}
    for _, binding in ipairs(cx:bindings()) do
      local key = binding.mode .. " " .. binding.keys
      local row = { count = counts[key] or 0, text = ("%s  %s  %s"):format(binding.mode, binding.keys, binding.command) }
      if row.count > 0 then used[#used + 1] = row else unused[#unused + 1] = row end
    end
    table.sort(used, function(a, b) return a.count > b.count end)
    local rows = {}
    for _, row in ipairs(failed) do
      rows[#rows + 1] = ("%6d  %s"):format(row.count, row.text)
    end
    for _, row in ipairs(used) do
      rows[#rows + 1] = ("%6d  %s"):format(row.count, row.text)
    end
    for _, row in ipairs(unused) do
      rows[#rows + 1] = ("%6s  %s"):format("never", row.text)
    end
    cx:show_list(("Keys: %d ran nothing; bindings: %d used, %d never"):format(#failed, #used, #unused), rows)
  end,
}

local function duration(seconds)
  local minutes = seconds // 60
  return ("%dh %02dm"):format(minutes // 60, minutes % 60)
end

-- :worktime: how long each document was worked on, the latest first:
-- the time between its keys, leaving out breaks of five minutes or more.
moosub.command {
  name = "worktime",
  description = "list how long each document was worked on, without breaks",
  args = {},
  run = function(cx)
    local documents, order = {}, {}
    local last_time, last_document
    read_log(function(time, name)
      local entry = documents[name]
      if not entry then
        entry = { name = name, seconds = 0 }
        documents[name] = entry
        order[#order + 1] = entry
      end
      if last_document == name and time - last_time < BREAK then
        entry.seconds = entry.seconds + (time - last_time)
      end
      entry.last = time
      last_time, last_document = time, name
    end)
    table.sort(order, function(a, b) return a.last > b.last end)
    local rows = {}
    for _, entry in ipairs(order) do
      if entry.name ~= "-" then
        rows[#rows + 1] = ("%s  %s  %s"):format(duration(entry.seconds), os.date("%Y-%m-%d", entry.last), entry.name)
      end
    end
    cx:show_list("Time worked, without breaks", rows)
  end,
}
