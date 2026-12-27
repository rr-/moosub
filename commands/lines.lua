-- The grid's commands that reorder or glue whole lines: :sub_move,
-- :sort_subs, :sub_glue_prev and :sub_glue_next. Ports of bubblesub2's
-- grid commands.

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
