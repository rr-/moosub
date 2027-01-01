-- The commands that move a line's edges: :snap_sub_boundary and :resize_sub
-- (through cx:set_boundary, so a glued neighbour goes along),
-- :snap_to_keyframe and :snap_to_scene_change (and their _nearest forms),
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
    if not current then moosub.fail("No subtitles") end
    local edge = args.start and "start" or "end"
    local at = args.prev and current - 1 or current + 1
    local neighbour = at >= 1 and cx:line(at)
    if not neighbour then
      moosub.fail(args.prev and "No previous subtitle to snap to" or "No next subtitle to snap to")
    end
    -- a start goes to the other line's end, an end to its start
    cx:set_boundary(current, edge, neighbour[FIELDS[args.start and "end" or "start"]])
    cx:preview(cx:line(current)[FIELDS[edge]])
  end,
}

moosub.command {
  name = "resize_sub",
  description = "set the selected subtitles' start or end time to a given time (2s, 1:02.5, 400ms)",
  range = true,
  args = {
    { one_of = { "--start", "--end" }, required = true },
    { "pts", type = "time" },
  },
  run = function(cx, args)
    local edge = args.start and "start" or "end"
    local pts, err = cx:resolve_time(args.pts, 0)
    if not pts then moosub.fail(err) end
    for _, i in ipairs(cx:selection()) do
      cx:set_boundary(i, edge, pts)
      local line = cx:line(i)
      if line.start_time > line.end_time then
        cx:edit(i, { start_time = line.end_time, end_time = line.start_time })
      end
    end
  end,
}

-- Moves the edge of each selected line to the nearest keyframe or scene
-- change (`kind`, as cx:mark takes it) before or after it, and fails when
-- no line had one that way.
local function snap_to_mark(kind, label)
  return function(cx, args)
    local lines = cx:selection()
    if #lines == 0 then return end
    local edge = args.start and "start" or "end"
    local direction = args.prev and "prev" or "next"
    local moved = false
    for _, i in ipairs(lines) do
      local target, err = cx:mark(kind, cx:line(i)[FIELDS[edge]], direction)
      if err then moosub.fail(err) end
      if target then
        cx:set_boundary(i, edge, target)
        moved = true
      end
    end
    if not moved then moosub.fail(("No %s in that direction"):format(label)) end
    cx:clear_flash()
    local current = cx:current()
    if current then cx:preview(cx:line(current)[FIELDS[edge]]) end
  end
end

-- The mark closest to `ms` in either direction (`ms` itself when it is one),
-- an earlier one winning a tie. Nil, and why, when there is none.
local function nearest_mark(cx, kind, ms)
  if cx:mark(kind, ms + 1, "prev") == ms then return ms end
  local before, err = cx:mark(kind, ms, "prev")
  if err then return nil, err end
  local after = cx:mark(kind, ms, "next")
  if before and after then return (ms - before <= after - ms) and before or after end
  return before or after
end

-- Like snap_to_mark, but to whichever mark is nearest, before or after.
local function snap_to_nearest_mark(kind, label)
  return function(cx, args)
    local lines = cx:selection()
    if #lines == 0 then return end
    local edge = args.start and "start" or "end"
    local moved = false
    for _, i in ipairs(lines) do
      local target, err = nearest_mark(cx, kind, cx:line(i)[FIELDS[edge]])
      if err then moosub.fail(err) end
      if target then
        cx:set_boundary(i, edge, target)
        moved = true
      end
    end
    if not moved then moosub.fail(("No %s to snap to"):format(label)) end
    cx:clear_flash()
    local current = cx:current()
    if current then cx:preview(cx:line(current)[FIELDS[edge]]) end
  end
end

local NEAREST_ARGS = { { one_of = { "--start", "--end" }, required = true } }

local MARK_ARGS = {
  { one_of = { "--start", "--end" }, required = true },
  { one_of = { "--prev", "--next" }, required = true },
}

moosub.command {
  name = "snap_to_keyframe",
  description = "snap the selected subtitles' boundary to a nearby keyframe",
  range = true,
  args = MARK_ARGS,
  run = snap_to_mark("keyframe", "keyframe"),
}

moosub.command {
  name = "snap_to_scene_change",
  description = "snap the selected subtitles' boundary to a nearby scene change (found in the video band)",
  range = true,
  args = MARK_ARGS,
  run = snap_to_mark("scene", "scene change"),
}

moosub.command {
  name = "snap_to_nearest_keyframe",
  description = "snap the selected subtitles' boundary to the nearest keyframe, either way",
  range = true,
  args = NEAREST_ARGS,
  run = snap_to_nearest_mark("keyframe", "keyframe"),
}

moosub.command {
  name = "snap_to_nearest_scene_change",
  description = "snap the selected subtitles' boundary to the nearest scene change, either way",
  range = true,
  args = NEAREST_ARGS,
  run = snap_to_nearest_mark("scene", "scene change"),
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
