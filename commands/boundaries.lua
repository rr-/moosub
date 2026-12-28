-- The commands that move a line's edges: :snap_sub_boundary and :resize_sub
-- (through cx:set_boundary, so a glued neighbour goes along),
-- :sub_place_at_frame and :align.

local FIELDS = { start = "start_time", ["end"] = "end_time" }

moosub.command {
  name = "snap_sub_boundary",
  description = "snap the current subtitle's boundary to a neighboring one",
  args = {
    { one_of = { "--start", "--end" }, required = true },
    { one_of = { "--prev", "--next" }, required = true },
  },
  run = function(cx, args)
    local current = cx:current()
    if not current then return end
    local edge = args.start and "start" or "end"
    local at = args.prev and current - 1 or current + 1
    local neighbour = at >= 1 and cx:line(at)
    if not neighbour then return end
    -- a start goes to the other line's end, an end to its start
    cx:set_boundary(current, edge, neighbour[FIELDS[args.start and "end" or "start"]])
    cx:preview(cx:line(current)[FIELDS[edge]])
  end,
}

moosub.command {
  name = "resize_sub",
  description = "set the selected subtitles' start or end time to a given pts",
  range = true,
  args = {
    { one_of = { "--start", "--end" }, required = true },
    { "pts", type = "int" },
  },
  run = function(cx, args)
    local edge = args.start and "start" or "end"
    for _, i in ipairs(cx:selection()) do
      cx:set_boundary(i, edge, args.pts)
      local line = cx:line(i)
      if line.start_time > line.end_time then
        cx:edit(i, { start_time = line.end_time, end_time = line.start_time })
      end
    end
  end,
}

moosub.command {
  name = "sub_place_at_frame",
  description = "move the selected subtitles to start at the current pts",
  range = true,
  args = {},
  run = function(cx)
    local pts = cx:position()
    if not pts then return end
    local stop = pts + cx:setting("default_sub_duration_ms")
    for _, i in ipairs(cx:selection()) do
      cx:edit(i, { start_time = pts, end_time = stop })
    end
  end,
}

moosub.command {
  name = "align",
  description = "snap the selected subtitles' boundaries to the nearest frames",
  range = true,
  args = {},
  run = function(cx)
    local lines = cx:selection()
    if #lines == 0 then return end
    -- no frame near 0 means no video
    if not cx:nearest_frame(0) then moosub.fail(cx:no_video()) end
    for _, i in ipairs(lines) do
      local line = cx:line(i)
      cx:edit(i, {
        start_time = cx:nearest_frame(line.start_time),
        end_time = cx:nearest_frame(line.end_time),
      })
    end
    cx:clear_flash()
  end,
}
