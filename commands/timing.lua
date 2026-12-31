-- The timing ex commands that take times (frames too): :shift, :stretch,
-- :start, :end_time and :dur. All act on the selection's span, an ex range
-- or the current line, and are one undo step each. Then :sub_shift_time,
-- which moves one edge of each selected line, and :sub_set_time, which
-- moves it to the playhead.
--
-- A word starting with `-` is a time, not an option (positional_only):
-- these commands take no options.

-- `time` from `from`, or the command fails as `name: <why>`.
local function resolve(cx, name, time, from)
  local ms, err = cx:resolve_time(time, from)
  if not ms then moosub.fail(name .. ": " .. err) end
  return ms
end

-- "1 line", "3 lines".
local function lines_of(count)
  return ("%d line%s"):format(count, count == 1 and "" or "s")
end

-- A parsed time as a flash says it: "+300 ms", "-2 frames", "0:02.500".
local function describe(time)
  local sign = time.relative and (((time.frames or time.ms) < 0) and "-" or "+") or ""
  if time.frames then
    local frames = math.abs(time.frames)
    return ("%s%d frame%s"):format(sign, frames, frames == 1 and "" or "s")
  end
  if time.relative then return ("%s%d ms"):format(sign, math.abs(time.ms)) end
  return moosub.format_time(time.ms)
end

-- Rust's f64::round_ties_even, as Python's round: halves go to even.
local function round_ms(value)
  local floor = math.floor(value)
  local rest = value - floor
  if rest > 0.5 or (rest == 0.5 and floor % 2 == 1) then floor = floor + 1 end
  return math.tointeger(floor)
end

moosub.command {
  name = "shift",
  description = "move the lines' start and end together (:shift +300ms)",
  range = true,
  args = { { "delta", type = "time" } },
  positional_only = true,
  run = function(cx, args)
    local delta = args.delta
    local first, last = cx:range()
    if not first then return end
    if not delta.relative then
      moosub.fail("shift needs a signed time, e.g. +300ms")
    end
    if not delta.frames then
      for i = first, last do
        if cx:line(i).start_time + delta.ms < 0 then
          moosub.fail("shift would move a line before 0:00")
        end
      end
    end
    local moved = {}
    for i = first, last do
      local line = cx:line(i)
      moved[i] = {
        start_time = resolve(cx, "shift", delta, line.start_time),
        end_time = resolve(cx, "shift", delta, line.end_time),
      }
    end
    for i = first, last do cx:edit(i, moved[i]) end
    cx:flash(("shifted %s by %s"):format(lines_of(last - first + 1), describe(delta)))
  end,
}

moosub.command {
  name = "stretch",
  description = "rescale the lines' times so they span T1 to T2; relative edges move "
    .. "the first start and last end (:stretch 1:00 2:00, :stretch -1f +4f)",
  range = true,
  args = { { "first", type = "time" }, { "last", type = "time" } },
  positional_only = true,
  run = function(cx, args)
    local first_arg, last_arg = args.first, args.last
    local first, last = cx:range()
    if not first then return end
    local old_first, old_last = math.maxinteger, math.mininteger
    for i = first, last do
      local line = cx:line(i)
      old_first = math.min(old_first, line.start_time)
      old_last = math.max(old_last, line.end_time)
    end
    local new_first = resolve(cx, "stretch", first_arg, old_first)
    local new_last = resolve(cx, "stretch", last_arg, old_last)
    if new_last <= new_first then
      moosub.fail("stretch: the end must be after the start")
    end
    if old_last <= old_first then moosub.fail("stretch: the lines span no time") end
    local scale = (new_last - new_first) / (old_last - old_first)
    local function scaled(ms) return round_ms(new_first + (ms - old_first) * scale) end
    for i = first, last do
      local line = cx:line(i)
      cx:edit(i, { start_time = scaled(line.start_time), end_time = scaled(line.end_time) })
    end
    cx:flash(("stretched %s to %s - %s"):format(
      lines_of(last - first + 1), moosub.format_time(new_first), moosub.format_time(new_last)))
  end,
}

-- A line's new start and end, for :start, :end_time and :dur.
local new_times = {
  start = function(cx, line, time)
    return resolve(cx, "start", time, line.start_time), line.end_time
  end,
  end_time = function(cx, line, time)
    return line.start_time, resolve(cx, "end_time", time, line.end_time)
  end,
  -- `+2f` moves the end by frames, `12f` makes it 12 frames long; a
  -- relative duration in ms isn't clamped: below 0 is refused
  dur = function(cx, line, time)
    if time.frames then
      local from = time.relative and line.end_time or line.start_time
      local by = { ms = 0, relative = true, frames = time.frames }
      return line.start_time, resolve(cx, "dur", by, from)
    elseif time.relative then
      return line.start_time, line.end_time + time.ms
    end
    return line.start_time, line.start_time + time.ms
  end,
}

local function set_time(name, description)
  moosub.command {
    name = name,
    description = description,
    range = true,
    args = { { "time", type = "time" } },
    positional_only = true,
    run = function(cx, args)
      local time = args.time
      local first, last = cx:range()
      if not first then return end
      local plan = {}
      for i = first, last do
        local start, finish = new_times[name](cx, cx:line(i), time)
        if start < 0 or finish < start then
          moosub.fail(("%s: line %d would end before it starts"):format(name, i))
        end
        plan[i] = { start, finish }
      end
      for i = first, last do
        local start, finish = plan[i][1], plan[i][2]
        if start ~= cx:line(i).start_time then cx:set_boundary(i, "start", start) end
        if finish ~= cx:line(i).end_time then cx:set_boundary(i, "end", finish) end
      end
      cx:flash(("%s set to %s on %s"):format(name, describe(time), lines_of(last - first + 1)))
    end,
  }
end

set_time("start", "set the lines' start time, absolute or relative (:start +100ms)")
set_time("end_time", "set the lines' end time, absolute or relative (:end +100ms)")
set_time("dur", "set the lines' duration, moving the end (:dur 2.5s)")

-- `delta` times `count`, held at the integers' ends.
local function scaled(delta, count)
  local limit = math.maxinteger // count
  if delta > limit then return math.maxinteger end
  if delta < -limit then return math.mininteger end
  return delta * count
end

moosub.command {
  name = "sub_shift_time",
  description = "shift the selected subtitles' start or end time",
  range = true,
  args = {
    { "delta", type = "int" },
    { one_of = { "--frames", "--ms" }, required = true },
    { one_of = { "--start", "--end" }, required = true },
  },
  run = function(cx, args)
    local delta = scaled(args.delta, args.count or 1)
    local edge = args.start and "start" or "end"
    local field = args.start and "start_time" or "end_time"
    local lines = cx:selection()
    for _, i in ipairs(lines) do
      local current = cx:line(i)[field]
      local target = args.frames and cx:step_frames(current, delta) or current + delta
      cx:set_boundary(i, edge, math.max(target, 0))
    end
    if #lines > 0 then
      local at = cx:current()
      if at then cx:preview(cx:line(at)[field]) end
    end
  end,
}

moosub.command {
  name = "sub_set_time",
  description = "set the selected subtitles' start or end time to the current pts",
  range = true,
  args = {
    { one_of = { "--start", "--end" }, required = true },
    "--chain",
  },
  run = function(cx, args)
    local pts = cx:position()
    if not pts then moosub.fail("No playhead: open a video with :video PATH") end
    if cx:count() == 0 then moosub.fail("No subtitles") end
    local edge = args.start and "start" or "end"
    for _, i in ipairs(cx:selection()) do
      cx:set_boundary(i, edge, pts)
    end
    local at = cx:current()
    -- spotting lines while playing: on to the next one, without the seek
    -- (and pause) that changing lines brings
    if
      args.chain
      and args["end"]
      and cx:setting("timing_autochain")
      and cx:playing()
      and not cx:visual()
      and at
      and at < cx:count()
    then
      cx:set_current(at + 1, false)
      return
    end
    if at then cx:preview(cx:line(at)[args.start and "start_time" or "end_time"]) end
  end,
}
