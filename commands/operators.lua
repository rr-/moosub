-- The grid's operators on lines: what `d` and `y` do with the lines a
-- motion, a selection or a doubled key covers.

moosub.operator {
  name = "sub_delete",
  description = "delete the subtitle lines covered by a motion or selection",
  aliases = { "d" },
  args = {},
  run = function(cx, span)
    cx:delete_lines(span:lines())
    if cx:mode() == "visual" then
      cx:normal_mode()
    end
  end,
}

moosub.operator {
  name = "sub_yank",
  description = "yank the subtitle lines covered by a motion or selection",
  aliases = { "y" },
  args = {},
  run = function(cx, span)
    local lines = span:lines()
    cx:yank_lines(lines)
    local n = #lines
    cx:flash(("yanked %d sub%s"):format(n, n == 1 and "" or "s"))
    if cx:mode() == "visual" then
      cx:normal_mode()
    end
  end,
}
