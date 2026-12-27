-- :fit_video: sizes the video pane to the picture, so it shows no bars.
moosub.command {
  name = "fit_video",
  description = "size the video pane to the picture, so it shows no bars",
  run = function(cx, args)
    if args[1] then moosub.usage("unexpected argument: " .. args[1]) end
    cx:fit_video()
  end,
}
