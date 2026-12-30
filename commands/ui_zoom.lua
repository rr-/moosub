-- The window's zoom, which is only the ui.scale setting: :zoom_ui and
-- :reset_ui_zoom.

-- The zoom's bounds; ui.scale itself only keeps it at or above 0.5.
local MIN_SCALE, MAX_SCALE = 0.5, 4.0

moosub.command {
  name = "zoom_ui",
  description = "make everything in the window bigger (or smaller, when negative) by tenths",
  args = { { "delta", type = "int" } },
  run = function(cx, args)
    local scale = cx:setting("ui.scale") + args.delta * (args.count or 1) / 10
    -- whole tenths, so steps back and forth land where they started
    scale = math.floor(scale * 10 + 0.5) / 10
    scale = math.min(math.max(scale, MIN_SCALE), MAX_SCALE)
    cx:set_setting("ui.scale", scale)
    cx:flash(("Zoom: %d%%"):format(math.floor(scale * 100 + 0.5)))
  end,
}

moosub.command {
  name = "reset_ui_zoom",
  description = "put the window's zoom back to the default",
  args = {},
  run = function(cx)
    cx:reset_setting("ui.scale")
    cx:flash("Zoom: 100%")
  end,
}
