-- The playhead commands: :seek, :toggle_pause, the plays and the seeks.

moosub.command {
  name = "seek",
  description = "seek to a time and select the line there (:seek 1:02.5)",
  args = { { "time", type = "time" } },
  positional_only = true,
  run = function(cx, args)
    local target, err = cx:resolve_time(args.time, cx:position() or 0)
    if not target then moosub.fail("seek: " .. err) end
    local at = cx:line_at(target)
    if at and cx:current() ~= at then
      -- the line change is not a reason to seek back to its start
      cx:set_current(at, false)
    end
    cx:seek(target)
    cx:flash("at " .. moosub.format_time(target))
  end,
}

-- Plays `start..stop` (on from `start` with no `stop`), or says why not.
local function play(cx, start, stop)
  if not cx:play_range(start, stop) then moosub.fail(cx:no_video()) end
  cx:clear_flash()
end

-- The current line's start and end, if there is one.
local function current_times(cx)
  local i = cx:current()
  local line = i and cx:line(i)
  if line then return line.start_time, line.end_time end
end

moosub.command {
  name = "toggle_pause",
  description = "toggle video playback pause",
  args = {},
  run = function(cx)
    if not cx:toggle_pause() then moosub.fail(cx:no_video()) end
    cx:clear_flash()
  end,
}

moosub.command {
  name = "play_current_subtitle",
  description = "play the video over the current subtitle's time range",
  args = {},
  run = function(cx)
    local start, stop = current_times(cx)
    if not start then moosub.fail("No subtitles") end
    play(cx, start, stop)
  end,
}

moosub.command {
  name = "play_region_around",
  description = "play a short region around the current subtitle's boundary",
  args = {
    { one_of = { "--start", "--end" }, required = true },
    { one_of = { "--before", "--after" } },
  },
  run = function(cx, args)
    local start, stop = current_times(cx)
    if not start then return end
    local boundary = args.start and start or stop
    play(
      cx,
      args.after and boundary or math.max(boundary - 500, 0),
      args.before and boundary or boundary + 500
    )
  end,
}

moosub.command {
  name = "sel_play",
  description = "play the time selection (the subtitle's times if none)",
  args = {},
  run = function(cx)
    local start, stop = cx:time_selection()
    if not start then start, stop = current_times(cx) end
    if start then play(cx, start, stop) end
  end,
}

-- The time selection's span, else the current line's.
local function seek_span(cx)
  local start, stop = cx:time_selection()
  if start then return start, stop end
  return current_times(cx)
end

moosub.command {
  name = "sub_seek_to_boundary",
  description = "seek the video to the start or end of the time selection, or of the current subtitle when nothing is selected",
  args = { { one_of = { "--start", "--end" }, required = true } },
  run = function(cx, args)
    local start, stop = seek_span(cx)
    if start then cx:seek(args.start and start or stop, true) end
  end,
}

moosub.command {
  name = "sub_seek_to_other_boundary",
  description = "seek the video to the other end of the time selection, or of the current subtitle when nothing is selected",
  args = {},
  run = function(cx)
    local start, stop = seek_span(cx)
    local pts = cx:position()
    if not (start and pts) then return end
    cx:seek(math.abs(pts - start) <= math.abs(pts - stop) and stop or start, true)
  end,
}

-- A float held to what an integer time can be, truncated towards zero as
-- Python's int().
local LIMIT = 1 << 62
local function truncate(value)
  if value ~= value then return 0 end
  value = math.min(math.max(value, -LIMIT), LIMIT)
  return math.tointeger(value >= 0 and math.floor(value) or math.ceil(value))
end

moosub.command {
  name = "seek_relative",
  description = "seek the video by a relative amount of frames or time",
  args = {
    { "delta", type = "float" },
    { one_of = { "--frames", "--seconds", "--centiseconds" }, required = true },
  },
  run = function(cx, args)
    local delta = args.delta * (args.count or 1)
    local current = cx:position() or 0
    local target
    if args.frames then
      target = cx:step_frames(current, truncate(delta))
    else
      target = truncate(math.max(current + delta * (args.seconds and 1000 or 10), 0))
    end
    cx:seek(target, true)
  end,
}

-- Seeks to the `args.count`th keyframe or scene change that way; nothing
-- when there is none that way, a reason when there are none at all.
local function seek_to_mark(kind)
  return function(cx, args)
    local direction = args.prev and "prev" or "next"
    local target, err = cx:mark(kind, cx:position() or 0, direction, args.count or 1)
    if err then moosub.fail(err) end
    if target then cx:seek(target, true) end
  end
end

moosub.command {
  name = "seek_to_keyframe",
  description = "seek the video to a nearby keyframe",
  args = { { one_of = { "--prev", "--next" }, required = true } },
  run = seek_to_mark("keyframe"),
}

moosub.command {
  name = "seek_to_scene_change",
  description = "seek the video to a nearby scene change (found in the video band)",
  args = { { one_of = { "--prev", "--next" }, required = true } },
  run = seek_to_mark("scene"),
}
