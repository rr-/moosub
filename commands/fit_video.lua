-- :fit_video: sizes the video pane to the picture, so it shows no bars.
moosub.command {
  name = "fit_video",
  description = "size the video pane to the picture, so it shows no bars",
  run = function(cx)
    cx:fit_video()
  end,
}
