-- The grid's commands that reorder or glue whole lines: :sub_move,
-- :sort_subs, :sub_glue_prev, :sub_glue_next and :merge_next, and the
-- ones that add a line: :sub_insert, :split_sub and :new_sub_at_pts.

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

-- A line address as `:m` and `:t` take it, as a count of lines before the
-- spot: `0` (the top), `3`, `.`, `$`, `+2`, `.-1`, `$-1`.
local function address(cx, word)
  local base, rest = word:match("^(%d+)(.*)$")
  if base then
    base = tonumber(base)
  elseif word:sub(1, 1) == "." then
    base, rest = cx:current() or 0, word:sub(2)
  elseif word:sub(1, 1) == "$" then
    base, rest = cx:count(), word:sub(2)
  else
    base, rest = cx:current() or 0, word
  end
  for sign, amount in rest:gmatch("([+-])(%d*)") do
    amount = amount == "" and 1 or tonumber(amount)
    base = base + (sign == "+" and amount or -amount)
  end
  if rest:gsub("[+-]%d*", "") ~= "" then
    moosub.fail("Invalid address: " .. word)
  end
  return math.max(0, math.min(base, cx:count()))
end

moosub.command {
  name = "sub_move_to",
  description = "move the lines of the range (:m) to after the line given (0 for the top)",
  aliases = { "m", "move" },
  range = true,
  args = { "dest" },
  run = function(cx, args)
    local first, last = cx:range()
    if not first then return end
    local dest = address(cx, args.dest)
    if dest > first - 1 and dest < last then
      moosub.fail("Cannot move a range of lines into itself")
    end
    if dest == first - 1 or dest == last then return end
    local order = {}
    if dest > last then
      for i = last + 1, dest do order[#order + 1] = i end
      for i = first, last do order[#order + 1] = i end
      cx:permute(first, order)
      cx:set_current(dest)
    else
      for i = first, last do order[#order + 1] = i end
      for i = dest + 1, first - 1 do order[#order + 1] = i end
      cx:permute(dest + 1, order)
      cx:set_current(dest + last - first + 1)
    end
  end,
}

-- What a copied line takes from its original.
local copied = {
  "start_time", "end_time", "style", "actor", "layer", "margin_l",
  "margin_r", "margin_v", "effect", "postprocess", "kind",
}
-- and the texts, as a multilingual document keeps them or not
local copied_texts = { "texts", "neutral", "own_note" }
local copied_text = { "text", "note" }

moosub.command {
  name = "sub_copy_to",
  description = "copy the lines of the range (:t) to after the line given (0 for the top)",
  aliases = { "t", "co", "copy" },
  range = true,
  args = { "dest" },
  run = function(cx, args)
    local first, last = cx:range()
    if not first then return end
    local dest = address(cx, args.dest)
    local made = {}
    for i = first, last do
      local line, fields = cx:line(i), {}
      for _, key in ipairs(copied) do fields[key] = line[key] end
      for _, key in ipairs(next(line.texts) and copied_texts or copied_text) do
        fields[key] = line[key]
      end
      made[#made + 1] = fields
    end
    for k, fields in ipairs(made) do
      cx:insert(dest + k, fields)
    end
    cx:set_current(dest + #made)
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
  description = "sort the selected subtitles (a range, a visual selection, else all) by a given field",
  range = true,
  args = {
    { "field", choices = { "actor", "end", "layer", "start", "style" } },
    "--reverse",
  },
  run = function(cx, args)
    local key = sort_keys[args.field]
    if cx:count() == 0 then return end
    -- a visual selection or a range (`:2,5sort_subs`); else every line
    local first, last = cx:visual()
    if not first then first, last = 1, cx:count() end
    if first == last then
      cx:flash("Only 1 row selected, nothing to sort (give a range: :%sort_subs)")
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

-- Selects `at` alone as the new current line.
local function land_on(cx, at)
  cx:set_current(at)
  cx:set_visual()
end

-- Splits line `i` at `pts`, which falls inside it: both halves keep every
-- language's text and the note.
local function split_at(cx, i, pts)
  local old_end = cx:line(i).end_time
  cx:edit(i, { end_time = pts })
  cx:duplicate(i)
  cx:edit(i + 1, { start_time = pts, end_time = old_end })
end

-- A `--pts` word as milliseconds: the time grammar of every other
-- command (`2s`, `1:02.5`, `400ms`; a bare number is seconds). A signed
-- one counts from 0, so `-700ms` is before the start.
local function resolve_pts(cx, time)
  local ms, err = cx:resolve_time(time, 0)
  if not ms then moosub.fail(err) end
  return ms
end

moosub.command {
  name = "split_sub",
  description = "split the subtitle at the playhead or a given time (--pts 2s, 1:02.5, 400ms)",
  args = { { "--pts", type = "time" } },
  run = function(cx, args)
    if cx:count() == 0 then moosub.fail("No subtitles to split") end
    local pts = args.pts and resolve_pts(cx, args.pts)
    if not pts then
      local at = cx:current()
      local playhead = cx:position()
      if not playhead then moosub.fail("No playhead: open a video with :video PATH") end
      if not at then moosub.fail("No current subtitle") end
      local line = cx:line(at)
      if not (line.start_time < playhead and playhead < line.end_time) then
        moosub.fail("PTS not inside current subtitle")
      end
      split_at(cx, at, playhead)
      land_on(cx, at + 1)
      return
    end
    local spanning = cx:lines_spanning(pts)
    if #spanning == 0 then moosub.fail("No subtitle spans that pts") end
    -- highest first, so each insertion leaves the lower ones in place
    for k = #spanning, 1, -1 do split_at(cx, spanning[k], pts) end
    if #spanning > 0 then
      -- the highest one's second half, pushed down by every other's
      land_on(cx, spanning[#spanning] + #spanning)
    end
  end,
}

-- Adds a line from `start` to `stop` (in either order) before line `at`.
local function add_line(cx, at, start, stop)
  cx:insert(at, { start_time = math.min(start, stop), end_time = math.max(start, stop) })
  land_on(cx, at)
end

moosub.command {
  name = "new_sub_at_pts",
  description = "insert a new subtitle at the playhead or a given time (4s, 1:02.5, 400ms)",
  -- `--anchor` is what the spectrogram's click passes; the anchor is always used
  args = { { "pts", type = "time", nargs = "?" }, "--by-end", "--anchor" },
  run = function(cx, args)
    local duration = cx:setting("default_sub_duration_ms")
    local pts = args.pts and resolve_pts(cx, args.pts)
    if not pts then
      -- at the playhead, before the first line starting after it, ending
      -- by that line's start
      pts = cx:position()
      if not pts then moosub.fail("No playhead: open a video with :video PATH") end
      local at = cx:first_starting_after(pts) or cx:count() + 1
      local stop = pts + duration
      local following = cx:line(at)
      if following then stop = math.min(stop, following.start_time) end
      add_line(cx, at, pts, math.max(stop, pts))
      return
    end
    local first, last = cx:visual()
    first = first or cx:current()
    last = last or first
    if not first then
      if args.by_end then
        add_line(cx, 1, math.max(pts - duration, 0), pts)
      else
        add_line(cx, 1, pts, pts + duration)
      end
      return
    end
    local anchor_start = cx:line(first).start_time
    local anchor_end = cx:line(last).end_time
    local after, before = pts >= anchor_end, pts <= anchor_start
    if args.by_end and after then
      add_line(cx, last + 1, anchor_end, pts)
    elseif args.by_end and before then
      add_line(cx, first, pts - duration, pts)
    elseif not args.by_end and after then
      add_line(cx, last + 1, pts, pts + duration)
    else
      add_line(cx, first, pts, pts + duration)
    end
  end,
}
