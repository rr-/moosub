-- The playhead commands: :seek.

moosub.command {
  name = "seek",
  description = "seek to a time and select the line there (:seek 1:02.5)",
  args = { { "time", type = "time" } },
  positional_only = true,
  run = function(cx, args)
    local target, err = cx:resolve_time(args.time, cx:position() or 0)
    if not target then moosub.fail("seek: " .. err) end
    local at = cx:line_at(target)
    if at and cx:current() ~= at then
      -- the line change is not a reason to seek back to its start
      cx:set_current(at, false)
    end
    cx:seek(target)
    cx:flash("at " .. moosub.format_time(target))
  end,
}
