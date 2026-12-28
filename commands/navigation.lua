-- The grid's commands that go to a line by its number: :goto_subtitle_number,
-- :select_subtitle_number and :goto_counted_subtitle, and the two that move
-- the selection's ends: :swap_selection_ends and :toggle_current_selection.

-- Goes to line `number`, held to the first and last line; false, with a
-- flash, when there are no lines.
local function go(cx, number)
  local count = cx:count()
  if count == 0 then
    cx:flash("No subtitles")
    return nil
  end
  local i = math.min(math.max(number, 1), count)
  cx:set_current(i)
  cx:clear_flash()
  return i
end

moosub.command {
  name = "goto_subtitle_number",
  description = "move to the subtitle line at the given 1-based number",
  args = { { "number", type = "int" } },
  run = function(cx, args)
    go(cx, args.number)
  end,
}

moosub.command {
  name = "select_subtitle_number",
  description = "move to and select the subtitle line at the given 1-based number",
  args = { { "number", type = "int" }, "--toggle" },
  run = function(cx, args)
    local i = go(cx, args.number)
    if not i then return end
    -- a click takes text normal mode's edit along
    cx:reopen_field_edit(i)
    if args.toggle then
      cx:toggle_current_selected()
    else
      cx:set_visual()
    end
  end,
}

moosub.command {
  name = "goto_counted_subtitle",
  description = "move to the subtitle line at the given count",
  args = {},
  run = function(cx, args)
    if args.count then go(cx, args.count) end
  end,
}

moosub.command {
  name = "swap_selection_ends",
  description = "swap the active end of the current selection",
  args = {},
  run = function(cx)
    cx:swap_visual_ends()
  end,
}

moosub.command {
  name = "toggle_current_selection",
  description = "toggle whether the current subtitle line is selected",
  args = {},
  run = function(cx)
    cx:toggle_current_selected()
  end,
}
