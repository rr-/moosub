-- The playhead commands: :seek, :toggle_pause and the plays.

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
