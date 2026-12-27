-- The grid's commands that reorder or glue whole lines: :sub_move,
-- :sort_subs, :sub_glue_prev and :sub_glue_next. Ports of bubblesub2's
-- grid commands.

-- The flags among `args` (from `allowed`, each without a value) and up to
-- `max` other words, refused as the Rust commands' parser does.
local function parse(args, allowed, max)
  local flags, words = {}, {}
  for _, word in ipairs(args) do
    if word:sub(1, 2) == "--" then
      local name, value = word:match("^([^=]*)=(.*)$")
      name = name or word
      if not allowed[name] then moosub.usage("unknown option: " .. name) end
      if value then moosub.usage(name .. " takes no value") end
      flags[name] = true
    elseif #words == max then
      moosub.usage("unexpected argument: " .. word)
    else
      words[#words + 1] = word
    end
  end
  return flags, words
end

moosub.command {
  name = "sub_move",
  description = "reorder the selected subtitles up or down the list",
  range = true,
  run = function(cx, args)
    local flags = parse(args, { ["--above"] = true, ["--below"] = true }, 0)
    if flags["--above"] and flags["--below"] then
      moosub.usage("--above and --below cannot go together")
    end
    if not (flags["--above"] or flags["--below"]) then
      moosub.usage("one of --above, --below is required")
    end
    local direction = flags["--above"] and -1 or 1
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
  complete = { "actor", "end", "layer", "start", "style" },
  run = function(cx, args)
    local flags, words = parse(args, { ["--reverse"] = true }, 1)
    local field = words[1]
    if not field then moosub.usage("expected a field") end
    local key = sort_keys[field]
    if not key then moosub.usage("unknown field: " .. field) end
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
    local reverse = flags["--reverse"]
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
    run = function(cx, args)
      parse(args, {}, 0)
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
