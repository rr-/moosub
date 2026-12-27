-- :toggle_comment: turns the selected lines into comments, and comments
-- (of any kind but dialogue) back into dialogue.
moosub.command {
  name = "toggle_comment",
  description = "toggle the comment state of the selected subtitles",
  range = true,
  args = {},
  run = function(cx)
    for _, i in ipairs(cx:selection()) do
      cx:edit(i, { comment = not cx:line(i).comment })
    end
  end,
}
