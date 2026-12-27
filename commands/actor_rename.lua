-- :actor_rename OLD NEW: renames an actor on every line that uses it; to
-- an existing name, it merges the two. Port of bubblesub2's
-- actor_commands.py.
moosub.command {
  name = "actor_rename",
  description = "rename an actor on every line that uses it (to an existing name, merging the two)",
  args = { "old_name", "new_name" },
  run = function(cx, args)
    local old, new = args.old_name, args.new_name
    local lines = cx:find({ actor = old })
    if #lines == 0 then moosub.fail(('No lines by "%s"'):format(old)) end
    -- renamed to itself: counted, but not copied for nothing
    if old ~= new then
      for _, i in ipairs(lines) do
        cx:edit(i, { actor = new })
      end
    end
    cx:flash(("%s → %s (%d lines)"):format(old, new, #lines))
  end,
}
