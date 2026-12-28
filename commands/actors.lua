-- The actors: :actors lists them, :actor_rename renames one.

-- :actors: each actor the lines use, in the order they first speak, with
-- how many lines they have.
moosub.command {
  name = "actors",
  description = "list the actors with their line counts",
  args = {},
  run = function(cx)
    local names, counts = {}, {}
    for _, line in cx:lines() do
      local actor = line.actor
      if actor ~= "" then
        if not counts[actor] then
          counts[actor] = 0
          names[#names + 1] = actor
        end
        counts[actor] = counts[actor] + 1
      end
    end
    local rows = {}
    for k, name in ipairs(names) do
      rows[k] = ("%s (%d)"):format(name, counts[name])
    end
    cx:show_list("Actors", rows)
  end,
}

-- :actor_rename OLD NEW: renames an actor on every line that uses it; to
-- an existing name, it merges the two.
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
