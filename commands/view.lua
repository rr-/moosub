-- The grid's view, moved without the cursor: :scroll_grid.

moosub.command {
  name = "scroll_grid",
  description = "scroll the grid's visible window without moving the cursor",
  args = { { "delta", type = "int" } },
  run = function(cx, args)
    local top, height = cx:viewport()
    local max_top = math.max(cx:count() - height, 0) + 1
    -- a delta past the end is checked first, as adding it could wrap
    if args.delta >= max_top then
      top = max_top
    else
      top = math.min(math.max(top + args.delta, 1), max_top)
    end
    cx:set_viewport_top(top)
  end,
}
