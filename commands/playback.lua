-- The playback speed, volume and mute commands. Port of bubblesub2's
-- playback_commands.py. Speeds and volumes are clamped by the player
-- (cx:set_playback), so these only do the arithmetic.

-- Python's bool, as the flashes show it.
local function python_bool(value)
  return value and "True" or "False"
end

moosub.command {
  name = "adjust_playback_speed",
  description = "adjust the playback speed by a relative amount",
  args = { { "delta", type = "float" } },
  run = function(cx, args)
    cx:set_playback({ speed = cx:playback().speed + args.delta * (args.count or 1) })
  end,
}

moosub.command {
  name = "reset_playback_speed",
  description = "reset the playback speed to 1.0",
  args = {},
  run = function(cx)
    cx:set_playback({ speed = 1.0 })
  end,
}

moosub.command {
  name = "adjust_volume",
  description = "adjust the playback volume by a relative amount",
  args = { { "delta", type = "int" } },
  run = function(cx, args)
    cx:set_playback({ volume = cx:playback().volume + args.delta * (args.count or 1) })
  end,
}

moosub.command {
  name = "toggle_mute",
  description = "toggle whether playback audio is muted",
  args = {},
  run = function(cx)
    cx:set_playback({ muted = not cx:playback().muted })
  end,
}

moosub.command {
  name = "volume",
  description = "show or set the playback volume",
  args = { { "value", type = "int", nargs = "?" } },
  run = function(cx, args)
    if args.value then cx:set_playback({ volume = args.value }) end
    cx:flash(("volume=%d"):format(cx:playback().volume))
  end,
}

moosub.command {
  name = "speed",
  description = "show or set the playback speed",
  args = { { "value", type = "float", nargs = "?" } },
  run = function(cx, args)
    if args.value then cx:set_playback({ speed = args.value }) end
    cx:flash(("speed=%.2f"):format(cx:playback().speed))
  end,
}

moosub.command {
  name = "mute",
  description = "show, set, or toggle whether playback audio is muted",
  args = {
    { one_of = { { "value", type = "int", choices = { 0, 1 }, nargs = "?" }, "--toggle" } },
  },
  run = function(cx, args)
    if args.toggle then
      cx:set_playback({ muted = not cx:playback().muted })
    elseif args.value then
      cx:set_playback({ muted = args.value == 1 })
    end
    cx:flash("muted=" .. python_bool(cx:playback().muted))
  end,
}

moosub.command {
  name = "unmute",
  description = "unmute playback audio",
  args = {},
  run = function(cx)
    cx:set_playback({ muted = false })
    cx:flash("muted=False")
  end,
}
