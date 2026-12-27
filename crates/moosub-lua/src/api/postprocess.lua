-- A soft shadow under a sign: a dark, blurred copy of the line one
-- layer below it, moved by dx and dy pixels (3 by default).
---@param line moosub.ScriptLine
---@param args moosub.Args
---@return moosub.Event[]
function shadowed(line, args)
  local dx = args.dx or 3
  local dy = args.dy or dx
  local tags, rest = moosub.split_tags(line.text)
  local pos = moosub.tag_args(tags, "pos")
  if not pos then
    error("shadowed needs a \\pos", 0)
  end
  local x, y = tonumber(pos[1]) + dx, tonumber(pos[2]) + dy
  local shadow = moosub.without_tags(tags, "pos", "1c", "blur")
    .. ("\\pos(%g,%g)\\1c&H000000&\\blur4"):format(x, y)
  return {
    {text = "{" .. shadow .. "}" .. rest, layer = line.layer},
    {text = line.text, layer = line.layer + 1},
  }
end
