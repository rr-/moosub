-- :cycle_actor and :cycle_style: step a field through the values the
-- nearby lines use, most recent first, like alt-tab.
--
-- :cycle_style offers the document's own styles, not its includes'.

-- How far :cycle_actor looks for the scene's recent actors, in lines each
-- way.
local NEARBY_LINES = 10

-- Where the last press left off, so that pressing again on the same lines
-- walks on along the same list: { what, targets, values, index }.
local memo

local function same_lines(a, b)
  if #a ~= #b then return false end
  for k = 1, #a do
    if a[k] ~= b[k] then return false end
  end
  return true
end

-- The values to cycle through, most recently used first: as found going up
-- from `targets`, then down from them, then (for actors) the document's
-- others, most used first, then the `defined` ones not used. The lines
-- being changed don't count, so repeated presses walk one stable list.
local function recent(cx, field, targets, defined)
  local first, last = targets[1], targets[#targets]
  local count = cx:count()
  local up, down_end
  if field == "actor" then
    up = math.max(first - NEARBY_LINES, 1)
    down_end = math.min(count, last + NEARBY_LINES)
  else
    up, down_end = 1, count
  end
  local skip = {}
  for _, i in ipairs(targets) do skip[i] = true end
  local found, seen = {}, {}
  local function add(value)
    if value ~= "" and not seen[value] then
      seen[value] = true
      found[#found + 1] = value
    end
  end
  for i = first - 1, up, -1 do
    if not skip[i] then add(cx:line(i)[field]) end
  end
  for i = first + 1, down_end do
    if not skip[i] then add(cx:line(i)[field]) end
  end
  if field == "actor" then
    local counts, names = {}, {}
    for _, line in cx:lines() do
      local value = line.actor
      if not counts[value] then
        counts[value] = 0
        names[#names + 1] = value
      end
      counts[value] = counts[value] + 1
    end
    table.sort(names, function(a, b)
      if counts[a] ~= counts[b] then return counts[a] > counts[b] end
      return a < b
    end)
    for _, value in ipairs(names) do add(value) end
  end
  for _, value in ipairs(defined) do add(value) end
  return found
end

local function cycle(field, cx, args)
  local cursor = cx:current()
  if not cursor then return end
  local selected = cx:selection()
  local targets = #selected > 1 and selected or { cursor }
  local current = cx:line(cursor)[field]
  local last = memo
  memo = nil
  if last and not (last.field == field and same_lines(last.targets, targets)
      and last.values[last.index] == current) then
    last = nil
  end
  -- pressed again: carry on along the same list; else the line's own value
  -- is where the cycle starts, so the first press goes to the most recent
  -- other one
  local values, start
  if last then
    values, start = last.values, last.index
  else
    values = recent(cx, field, targets, field == "style" and cx:style_names() or {})
    if current ~= "" then
      for k = #values, 1, -1 do
        if values[k] == current then table.remove(values, k) end
      end
      table.insert(values, 1, current)
      start = 1
    end
  end
  if #values == 0 or (#values == 1 and start) then
    cx:flash(("No other %ss"):format(field))
    return
  end
  local step = args.count or 1
  -- before the first value going on, at it going back
  local base = start or (args.reverse and 1 or 0)
  local delta = args.reverse and -step or step
  local index = (base - 1 + delta) % #values + 1
  for _, i in ipairs(targets) do
    cx:edit(i, { [field] = values[index] })
  end
  cx:flash(("%s: %s"):format(field, values[index]))
  memo = { field = field, targets = targets, values = values, index = index }
end

moosub.command {
  name = "cycle_actor",
  description = "cycle the actor field through the actors of the nearby lines, most "
    .. "recently used (above this line) first, then the document's others, "
    .. "most used first",
  args = { "--reverse" },
  run = function(cx, args) cycle("actor", cx, args) end,
}

moosub.command {
  name = "cycle_style",
  description = "cycle the style field through the styles in use and defined, most "
    .. "recently used (above this line) first",
  args = { "--reverse" },
  run = function(cx, args) cycle("style", cx, args) end,
}
