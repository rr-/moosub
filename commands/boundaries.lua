-- The commands that move a line's edges to the playhead or the frames:
-- :sub_place_at_frame and :align.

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
