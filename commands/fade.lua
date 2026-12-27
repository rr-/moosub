-- :fade in|out|both MS [--color black|white|RRGGBB]: fades the lines
-- from or into a colour with a \t animation of the primary, outline and
-- shadow colours, back to or from those of each line's style. Without
-- --color the fade is to or from black (101010, as the old plugin had
-- it); a line whose style is missing fades from or to white text with a
-- black outline and shadow. Port of bubblesub2's fade_commands.py.

local BLACK = "101010"
local FALLBACK = { "FFFFFF", "000000", "000000" }

-- "black", "white", "RRGGBB" or "#RRGGBB" as upper-case RRGGBB: the
-- type of --color.
local function parse_color(text)
  local lower = text:lower()
  if lower == "black" then return BLACK end
  if lower == "white" then return "FFFFFF" end
  local digits = text:gsub("^#", "", 1)
  if not digits:match("^%x%x%x%x%x%x$") then
    return nil, ("unknown color '%s'"):format(text)
  end
  return digits:upper()
end

-- An ASS colour, "&HAABBGGRR", as RRGGBB.
local function rgb(colour)
  local digits = colour:gsub("^&H", "", 1):gsub("&$", "", 1)
  digits = (("0"):rep(8) .. digits):sub(-8)
  return (digits:sub(7, 8) .. digits:sub(5, 6) .. digits:sub(3, 4)):upper()
end

-- \1c&HBBGGRR&\3c...\4c... for the primary, outline and shadow colours.
local function tags(colors)
  local out = {}
  for i, number in ipairs({ 1, 3, 4 }) do
    local c = colors[i]
    out[i] = ("\\%dc&H%s%s%s&"):format(number, c:sub(5, 6), c:sub(3, 4), c:sub(1, 2))
  end
  return table.concat(out)
end

moosub.command {
  name = "fade",
  description = "fade the subtitles in or out of black or white (:fade in 300)",
  range = true,
  args = {
    { "mode", choices = { "in", "out", "both" } },
    { "duration", type = "int" },
    { "-c", "--color", type = parse_color, default = BLACK },
  },
  run = function(cx, args)
    local mode, ms, color = args.mode, args.duration, args.color
    if cx:count() == 0 then return end
    if ms <= 0 then moosub.fail("fade duration must be positive") end
    local targets = cx:selection()
    if #targets == 0 then return end
    local flat = tags({ color, color, color })
    for _, i in ipairs(targets) do
      local line = cx:line(i)
      local style = cx:style(line.style)
      local own = tags(style
        and { rgb(style.primary_colour), rgb(style.outline_colour), rgb(style.back_colour) }
        or FALLBACK)
      local prefix = ""
      if mode ~= "out" then
        prefix = ("{%s\\t(0,%d,%s)}"):format(flat, ms, own)
      end
      if mode ~= "in" then
        local length = line.end_time - line.start_time
        prefix = prefix .. ("{\\t(%d,%d,%s)}"):format(math.max(length - ms, 0), length, flat)
      end
      cx:edit(i, { text = prefix .. line.text })
    end
    cx:normal_mode()
    cx:flash(("faded %d lines"):format(#targets))
  end,
}
