-- :snap, over cx:snap_includes.

moosub.command {
  name = "snap",
  description = "line the current line's included lines up with this video's scene cuts, where "
    .. "they're a frame or two off the included file's",
  args = {},
  run = function(cx)
    local current = cx:current()
    if not current then moosub.fail("Not a line that includes another file") end
    local on_cuts, moved, unmatched = cx:snap_includes(current)
    local message = ("%d edges on cuts, %d moved"):format(on_cuts, moved)
    if #unmatched > 0 then
      local missed = {}
      for k, ms in ipairs(unmatched) do missed[k] = moosub.format_time(ms) end
      message = message .. ("; no cut here for %s (another edit?)"):format(table.concat(missed, ", "))
    end
    cx:flash(message)
  end,
}
