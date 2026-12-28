-- :toggle_fullscreen: switches the window in or out of fullscreen.
moosub.command {
  name = "toggle_fullscreen",
  description = "switch the window in or out of fullscreen",
  args = {},
  run = function(cx)
    cx:toggle_fullscreen()
  end,
}
