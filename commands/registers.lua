-- :registers, listing what the registers hold, as vim's does.

-- vim's order: the unnamed and yank registers, the numbered deletes,
-- the named ones, then the small delete and the read-only ones.
local NAMES = { '"', "0" }
for digit = 1, 9 do
  NAMES[#NAMES + 1] = tostring(digit)
end
for code = string.byte("a"), string.byte("z") do
  NAMES[#NAMES + 1] = string.char(code)
end
for _, name in ipairs({ "-", ".", ":", "/", "%" }) do
  NAMES[#NAMES + 1] = name
end

-- What a row shows of a register's text: its first line, cut short, with
-- a mark for the lines left out and for whole lines.
local function preview(text, linewise, lines)
  local first = text:match("^[^\n]*")
  if #first > 40 then
    first = first:sub(1, 39) .. "…"
  end
  local extra = lines and lines > 1 and ("  (%d subs)"):format(lines) or ""
  return (linewise and "^J " or "") .. first .. extra
end

moosub.command {
  name = "registers",
  description = "list what the registers hold",
  aliases = { "reg", "display" },
  args = {},
  run = function(cx)
    local rows = {}
    for _, name in ipairs(NAMES) do
      local text, linewise, lines = cx:register(name)
      if text then
        rows[#rows + 1] = ('"%s   %s'):format(name, preview(text, linewise, lines))
      end
    end
    if #rows == 0 then
      cx:flash("no registers set")
    else
      cx:show_list("Registers", rows)
    end
  end,
}
