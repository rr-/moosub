-- The grid's operators on lines: what `d`, `y` and `_` do with the lines
-- a motion, a selection or a doubled key covers.

moosub.operator {
  name = "sub_delete",
  description = "delete the subtitle lines covered by a motion or selection",
  aliases = { "d" },
  args = {},
  run = function(cx, span, args)
    -- kept in the unnamed register unless another was typed (`"add`),
    -- so `p` puts them back as in vim
    if span.count == 0 then moosub.fail("No subtitles to delete") end
    cx:delete_lines(span, args.register or '"')
    -- as vim's `report`: only a bigger deletion is announced
    if span.count > 2 then cx:flash(("%d fewer lines"):format(span.count)) end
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
    -- as in vim, the cursor goes to the first yanked line (`yk`, `ygg`)
    if span.first and span.first ~= cx:current() then
      cx:set_current(span.first)
    end
  end,
}

-- `text` without its leading and trailing line breaks.
local function trim_breaks(text)
  return (text:gsub("^\n+", ""):gsub("\n+$", ""))
end

moosub.operator {
  name = "sub_merge",
  aliases = { "j", "join" },
  description = "merge the subtitle lines covered by a motion or selection",
  args = {},
  run = function(cx, span)
    -- doubled (`__`): the current line and the next, whatever the count
    local first, last = span.first, span.last
    if span.doubled then
      first = cx:current()
      last = first + 1
    end
    if last > cx:count() or first >= last then
      return
    end
    -- a row each, so no row comes out blank
    local rows = {}
    for i = first, last do
      local text = trim_breaks(cx:line(i).text)
      if text ~= "" then
        rows[#rows + 1] = text
      end
    end
    cx:merge_lines(first, last, table.concat(rows, "\n"), cx:line(first).note, true)
    cx:set_current(first)
    cx:set_visual()
    if cx:mode() == "visual" then
      cx:normal_mode()
    end
    -- the rows are joined with a break, which the text alone doesn't say
    cx:flash(("merged %d lines, rows joined by \\N"):format(last - first + 1))
  end,
}
