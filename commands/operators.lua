-- The grid's operators on lines: what `d` and `y` do with the lines a
-- motion, a selection or a doubled key covers.

moosub.operator {
  name = "sub_delete",
  description = "delete the subtitle lines covered by a motion or selection",
  aliases = { "d" },
  args = {},
  run = function(cx, span, args)
    -- kept nowhere unless a register was typed (`"add`)
    cx:delete_lines(span, args.register)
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
  run = function(cx, span, args)
    cx:yank_lines(span, args.register)
    local n = span.count
    cx:flash(("yanked %d sub%s"):format(n, n == 1 and "" or "s"))
    if cx:mode() == "visual" then
      cx:normal_mode()
    end
  end,
}
