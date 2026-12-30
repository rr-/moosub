-- :resize_pane: moves a splitter by twentieths, as <c-w>+/- and <c-w></>
-- do in vim's windows.
moosub.command {
  name = "resize_pane",
  description = "grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink",
  args = { { "split", choices = { "media", "video" } }, { "steps", type = "int" } },
  run = function(cx, args)
    cx:resize_pane(args.split, args.steps * (args.count or 1))
  end,
}
