-- <config>/plugins/nudge.lua: `:nudge 250` moves the selected lines
-- 250 ms later, `:nudge -250` earlier; 100 ms when no number is given.
moosub.command{
  name = "nudge",
  description = "move the selected lines by N ms (default 100)",
  range = true,
  run = function(cx, args)
    local ms = math.tointeger(tonumber(args[1] or "100"))
    if not ms then
      moosub.fail("nudge: not a whole number of ms: " .. args[1])
    end
    local lines = cx:selection()
    for _, i in ipairs(lines) do
      local line = cx:line(i)
      cx:edit(i, {start_time = line.start_time + ms, end_time = line.end_time + ms})
    end
    cx:flash(("nudged %d lines by %d ms"):format(#lines, ms))
  end,
}
