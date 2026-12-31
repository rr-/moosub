-- Karaoke: :sub_split_karaoke and :sub_merge_karaoke, which cut lines at
-- their \k tags and join lines with \k tags between them, and the commands
-- of timing mode's s<key> grammar, which work on a syllable boundary of the
-- current line.
--
-- Boundary n lies between syllables n and n + 1, at ends[n], the ends
-- being what moosub.karaoke_ends gives: milliseconds after the line's start.

-- `ms` in centiseconds, halves to even as Python's round does.
local function centiseconds(ms)
  local whole, rest = ms // 10, ms % 10
  if rest > 5 or (rest == 5 and whole % 2 == 1) then whole = whole + 1 end
  return whole
end

moosub.command {
  name = "sub_split_karaoke",
  description = "split the selected subtitles on their karaoke (\\k) tags",
  args = {},
  run = function(cx)
    local first, last = cx:range()
    if not first then return end
    local split_any = false
    -- from the end, so the pieces put in don't move the lines to come
    for i = last, first, -1 do
      local line = cx:line(i)
      local durations, texts = moosub.split_karaoke(line.text)
      if durations then
        split_any = true
        local pieces = {}
        local time = line.start_time
        for n, duration in ipairs(durations) do
          local stop = math.min(line.end_time, time + duration)
          pieces[n] = { start_time = time, end_time = stop, text = texts[n] }
          time = stop
        end
        cx:split_line(i, pieces)
      end
    end
    if not split_any then moosub.fail("No karaoke tags to split") end
    cx:set_visual()
    cx:set_current(first)
    cx:clear_flash()
  end,
}

moosub.command {
  name = "sub_merge_karaoke",
  description = "merge the selected subtitles, adding karaoke tags between them",
  range = true,
  args = {},
  run = function(cx)
    if cx:count() == 0 then return end
    local first, last = cx:visual()
    if not first then moosub.fail("No visual selection") end
    if first == last then moosub.fail("Only 1 row selected, nothing to merge") end
    local text, note = {}, {}
    for i = first, last do
      local line = cx:line(i)
      local ms = line.end_time - line.start_time
      text[#text + 1] = ("{\\k%d}%s"):format(centiseconds(ms), line.text)
      note[#note + 1] = line.note
    end
    cx:merge_lines(first, last, table.concat(text), table.concat(note))
    cx:set_visual()
    cx:set_current(first)
    cx:clear_flash()
  end,
}

-- The current line, its fields and its syllables' ends; `none` is the
-- failure when it has no syllables.
local function current_syllables(cx, none)
  local i = cx:current()
  if not i then moosub.fail("No subtitles") end
  local line = cx:line(i)
  local ends = moosub.karaoke_ends(line.text)
  if #ends == 0 then moosub.fail(none) end
  return i, line, ends
end

-- The same, with a boundary to work on.
local function current_boundaries(cx)
  local i, line, ends = current_syllables(cx, "No karaoke tags on this line")
  if #ends < 2 then moosub.fail("No karaoke boundary on this line") end
  return i, line, ends
end

-- The boundary picked on line `i`, if it still has it.
local function picked(cx, i, ends)
  local boundary = cx:picked_boundary(i)
  if boundary and boundary < #ends then return boundary end
end

-- The boundary picked on the line, else the one nearest the playhead,
-- which gets picked so that the next keys go on with it.
local function picked_or_nearest(cx, i, line, ends)
  local boundary = picked(cx, i, ends)
  if boundary then return boundary end
  local pts = cx:position()
  if not pts then moosub.fail("No karaoke boundary picked") end
  local nearest, distance
  for n = 1, #ends - 1 do
    local away = math.abs(line.start_time + ends[n] - pts)
    if not distance or away < distance then nearest, distance = n, away end
  end
  cx:pick_boundary(i, nearest)
  return nearest
end

-- Moves `boundary` of the line to `target` ms and picks it.
local function move_to(cx, i, line, boundary, target)
  local text = moosub.karaoke_move_boundary(
    line.text, boundary, target - line.start_time, line.end_time - line.start_time)
  cx:edit(i, { text = text })
  cx:pick_boundary(i, boundary)
  cx:clear_flash()
end

-- The syllable the playhead is in.
local function at_playhead(cx, line, ends)
  local pts = cx:position()
  if pts then
    local offset = pts - line.start_time
    local from = 0
    for n, stop in ipairs(ends) do
      if from <= offset and offset < stop then return n end
      from = stop
    end
  end
  moosub.fail("No karaoke syllable at the playhead")
end

-- Plays `start..stop`, or says why not.
local function play(cx, start, stop)
  if not cx:play_range(start, stop) then moosub.fail(cx:no_video()) end
  cx:clear_flash()
end

local function pick_command(name, description, step)
  moosub.command {
    name = name,
    description = description,
    args = {},
    run = function(cx, args)
      local i, line, ends = current_boundaries(cx)
      local last = #ends - 1
      local boundary = picked(cx, i, ends)
      if not boundary then
        boundary = step > 0 and 1 or last
      else
        boundary = math.max(1, math.min(last, boundary + step * (args.count or 1)))
      end
      cx:pick_boundary(i, boundary)
      cx:clear_flash()
      cx:seek(line.start_time + ends[boundary], true)
    end,
  }
end

pick_command("karaoke_next_boundary", "pick the current subtitle's next karaoke syllable boundary", 1)
pick_command("karaoke_previous_boundary", "pick the current subtitle's previous karaoke syllable boundary", -1)

moosub.command {
  name = "karaoke_set_boundary",
  description = "move a karaoke syllable boundary of the current subtitle to the current pts",
  args = { { "--boundary", type = "int" }, { "--pts", type = "time" } },
  run = function(cx, args)
    local i, line, ends = current_boundaries(cx)
    local boundary
    if args.boundary then
      boundary = args.boundary
      if boundary < 1 or boundary >= #ends then
        moosub.fail(("No karaoke boundary %d"):format(boundary))
      end
    else
      boundary = picked_or_nearest(cx, i, line, ends)
    end
    local target = cx:position()
    if args.pts then
      local err
      target, err = cx:resolve_time(args.pts, 0)
      if not target then moosub.fail(err) end
    end
    if not target then return end
    move_to(cx, i, line, boundary, target)
  end,
}

-- A frame is a centisecond with no video, and the tags count centiseconds
-- either way: a step that rounds back to where it was goes on to the next.
local function step_target(cx, line, current, delta)
  local target = cx:step_frames(current, delta)
  -- no frame that way leaves it where it is
  if (delta > 0 and target < current) or (delta < 0 and target > current) then
    target = current
  end
  if centiseconds(target - line.start_time) == centiseconds(current - line.start_time) then
    target = current + (delta > 0 and 10 or -10)
  end
  return target
end

moosub.command {
  name = "karaoke_shift_boundary",
  description = "move the picked karaoke syllable boundary, or the one nearest the playhead, "
    .. "by frames or time",
  args = {
    { "delta", type = "int" },
    { one_of = { "--frames", "--ms" }, required = true },
  },
  run = function(cx, args)
    local i, line, ends = current_boundaries(cx)
    local delta = args.delta * (args.count or 1)
    local boundary = picked_or_nearest(cx, i, line, ends)
    if delta == 0 then return end
    local current = line.start_time + ends[boundary]
    local target
    if args.ms then
      target = current + delta
    else
      target = step_target(cx, line, current, delta)
    end
    move_to(cx, i, line, boundary, target)
    local moved = moosub.karaoke_ends(cx:line(i).text)
    cx:preview(line.start_time + moved[boundary])
  end,
}

moosub.command {
  name = "karaoke_split_syllable",
  description = "split the current subtitle's karaoke syllable under the playhead at the playhead",
  args = {},
  run = function(cx)
    local i, line, ends = current_syllables(cx, "No karaoke syllables")
    at_playhead(cx, line, ends)
    local text, boundary =
      moosub.karaoke_split_syllable(line.text, cx:position() - line.start_time)
    if not text then moosub.fail("The playhead is on a syllable's edge") end
    cx:edit(i, { text = text })
    cx:pick_boundary(i, boundary)
    cx:clear_flash()
  end,
}

moosub.command {
  name = "karaoke_join_syllable",
  description = "join a karaoke syllable of the current subtitle with the next one: the one "
    .. "after the picked boundary, or the one under the playhead",
  args = {},
  run = function(cx)
    local i, line, ends = current_syllables(cx, "No karaoke syllables")
    local boundary = picked(cx, i, ends)
    local syllable = boundary and boundary + 1 or at_playhead(cx, line, ends)
    local joined = moosub.karaoke_join_syllable(line.text, syllable)
    if not joined then moosub.fail("No karaoke syllable after it to join") end
    cx:edit(i, { text = joined })
    cx:clear_flash()
  end,
}

moosub.command {
  name = "karaoke_play_syllable",
  description = "play one karaoke syllable of the current subtitle: the one after the picked "
    .. "boundary, or the first",
  args = { { "number", type = "int", nargs = "?" } },
  run = function(cx, args)
    local i, line, ends = current_syllables(cx, "No karaoke syllables")
    local syllable = args.number
    if syllable == nil then
      local boundary = picked(cx, i, ends)
      syllable = boundary and boundary + 1 or 1
    elseif syllable < 1 or syllable > #ends then
      moosub.fail(("No karaoke syllable %d"):format(syllable))
    end
    play(cx, line.start_time + (ends[syllable - 1] or 0), line.start_time + ends[syllable])
  end,
}

moosub.command {
  name = "karaoke_play_boundary",
  description = "play half a second either side of the picked karaoke boundary, or the one "
    .. "nearest the playhead",
  args = {},
  run = function(cx)
    local i, line, ends = current_boundaries(cx)
    local at = line.start_time + ends[picked_or_nearest(cx, i, line, ends)]
    play(cx, math.max(0, at - 500), at + 500)
  end,
}
