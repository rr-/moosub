-- :marks, :jumps and :changes, listing the places each names as vim's do.

-- What a row shows of a line: its text, cut short.
local function preview(text)
  text = text:gsub("\n", " ")
  if #text > 40 then
    text = text:sub(1, 39) .. "…"
  end
  return text
end

local function list(kind, title, empty, label)
  return function(cx)
    local rows = {}
    for _, spot in ipairs(cx:spots(kind)) do
      rows[#rows + 1] = ("%s%5d %3d  %s"):format(label(spot), spot.line, spot.column, preview(spot.text))
    end
    if #rows == 0 then
      cx:flash(empty)
    else
      cx:show_list(title, rows)
    end
  end
end

moosub.command {
  name = "marks",
  description = "list the marks",
  args = {},
  run = list("marks", "Marks", "no marks set", function(spot)
    return ("'%s "):format(spot.name)
  end),
}

moosub.command {
  name = "jumps",
  description = "list the jump list, oldest first",
  args = {},
  run = list("jumps", "Jumps", "no jumps", function()
    return ""
  end),
}

moosub.command {
  name = "changes",
  description = "list the change list, oldest first",
  args = {},
  run = list("changes", "Changes", "no changes", function()
    return ""
  end),
}
