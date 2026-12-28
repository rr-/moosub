-- The grid's commands that reorder or glue whole lines: :sub_move,
-- :sort_subs, :sub_glue_prev, :sub_glue_next and :merge_next, and the
-- ones that add a line: :sub_insert.

moosub.command {
  name = "sub_move",
  description = "reorder the selected subtitles up or down the list",
  range = true,
  args = { { one_of = { "--above", "--below" }, required = true } },
  run = function(cx, args)
    local direction = args.above and -1 or 1
    local lines = cx:selection()
    for _ = 1, args.count or 1 do
      if not cx:move_lines(lines, direction) then break end
      for k, i in ipairs(lines) do
        lines[k] = i + direction
      end
    end
  end,
}

-- What `sort_subs` sorts by: its words, and the line field each reads.
local sort_keys = {
  actor = "actor",
  ["end"] = "end_time",
  layer = "layer",
  start = "start_time",
  style = "style",
}

moosub.command {
  name = "sort_subs",
  description = "sort the visually selected subtitles by a given field",
  range = true,
  args = {
    { "field", choices = { "actor", "end", "layer", "start", "style" } },
    "--reverse",
  },
  run = function(cx, args)
    local key = sort_keys[args.field]
    if cx:count() == 0 then return end
    local first, last = cx:visual()
    if not first then
      cx:flash("No visual selection")
      return
    end
    if first == last then
      cx:flash("Only 1 row selected, nothing to sort")
      return
    end
    local keys, order = {}, {}
    for i = first, last do
      keys[i] = cx:line(i)[key]
      order[#order + 1] = i
    end
    local reverse = args.reverse
    -- stable either way, as Python's `sorted(reverse=True)` is
    table.sort(order, function(a, b)
      if keys[a] == keys[b] then return a < b end
      if reverse then return keys[a] > keys[b] end
      return keys[a] < keys[b]
    end)
    cx:permute(first, order)
    cx:clear_flash()
  end,
}

-- `sub_glue_prev` and `sub_glue_next`: the current line's `edge` meets the
-- neighbour `step` away.
local function glue(name, description, edge, step, other_edge, missing)
  moosub.command {
    name = name,
    description = description,
    args = {},
    run = function(cx)
      local i = cx:current()
      if not i or cx:count() == 0 then return end
      local neighbour = cx:line(i + step)
      if not neighbour then
        cx:flash(missing)
        return
      end
      cx:edit(i, { [edge] = neighbour[other_edge] })
      cx:clear_flash()
    end,
  }
end

glue(
  "sub_glue_prev",
  "extend the current subtitle's start to meet the previous one",
  "start_time",
  -1,
  "end_time",
  "No previous subtitle"
)
glue(
  "sub_glue_next",
  "extend the current subtitle's end to meet the next one",
  "end_time",
  1,
  "start_time",
  "No next subtitle"
)

moosub.command {
  name = "merge_next",
  description = "merge the next subtitle into the current one (texts on separate lines), staying in the current mode",
  args = {},
  run = function(cx)
    local i = cx:current()
    if not i or cx:count() == 0 then return end
    if i >= cx:count() then
      cx:flash("No next subtitle")
      return
    end
    -- merge exactly this one and the next
    local first, last = cx:visual()
    cx:set_visual()
    cx:run("sub_merge")
    if not cx:visual() then cx:set_visual(first, last) end
    -- the merged subtitle is a new line: load its times
    local merged = cx:current()
    if cx:mode() == "timing" and merged then
      local line = cx:line(merged)
      cx:select_time(line.start_time, line.end_time)
    end
  end,
}

-- A new line's times right before line `first` or right after line `last`:
-- glued to it, reaching to the neighbour on the other side when that is
-- within `duration`.
local function times_next_to(cx, first, last, before, duration)
  if before then
    local stop = cx:line(first).start_time
    local start = math.max(stop - duration, 0)
    local previous = cx:line(first - 1)
    if previous and start < previous.end_time and previous.end_time < stop then
      start = previous.end_time
    end
    return start, stop
  end
  local start = cx:line(last).end_time
  local stop = start + duration
  local following = cx:line(last + 1)
  if following and start < following.start_time and following.start_time < stop then
    stop = following.start_time
  end
  return start, stop
end

moosub.command {
  name = "sub_insert",
  description = "insert a new blank subtitle before or after the selection",
  args = { { one_of = { "--before", "--after" }, required = true }, "--timed" },
  run = function(cx, args)
    local first, last = cx:range()
    local at = 1
    if first then at = args.before and first or last + 1 end
    local start, stop
    if first and args.timed then
      local duration = cx:setting("default_sub_duration_ms")
      start, stop = times_next_to(cx, first, last, args.before, duration)
    end
    cx:new_line(at)
    if start then cx:edit(at, { start_time = start, end_time = stop }) end
    if cx:mode() ~= "timing" then cx:run("enter_mode", "normal") end
  end,
}
