-- The grid's line motions: where the cursor goes, for a key to move by or
-- for an operator to act up to.

moosub.motion {
  name = "relative",
  description = "move the cursor by N lines",
  hidden = true,
  args = { { "delta", type = "int" } },
  positional_only = true,
  target = function(cx, args)
    local n = cx:count()
    if n == 0 then
      return nil
    end
    local from = cx:current() or 1
    local to = math.max(1, math.min(n, from + args.delta * (args.count or 1)))
    -- k on the first line fails, as in vim, so d k there deletes nothing
    if to == from and args.delta ~= 0 then
      return nil
    end
    return to
  end,
}
