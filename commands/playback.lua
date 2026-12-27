-- The playback speed, volume and mute commands. Port of bubblesub2's
-- playback_commands.py. Speeds and volumes are clamped by the player
-- (cx:set_playback), so these only do the arithmetic.

-- The one word of args, or nil; more is an error.
local function optional_word(args)
  if args[2] then moosub.usage("unexpected argument: " .. args[2]) end
  return args[1]
end

local function no_args(args)
  if args[1] then moosub.usage("unexpected argument: " .. args[1]) end
end

local function required_word(args, what)
  local word = optional_word(args)
  if not word then moosub.usage("expected " .. what) end
  return word
end

-- A number as Rust's f64 parse reads it: decimal, inf or nan, no hex.
local function float(word)
  local sign, rest = word:match("^([+-]?)(.*)$")
  local special = ({ inf = math.huge, infinity = math.huge, nan = 0 / 0 })[rest:lower()]
  if special then return sign == "-" and -special or special end
  return not rest:match("^0[xX]") and tonumber(word) or moosub.usage("not a number: " .. word)
end

local function integer(word)
  return word:match("^[+-]?%d+$") and math.tointeger(tonumber(word))
    or moosub.usage("not a number: " .. word)
end

-- Python's bool, as the flashes show it.
local function python_bool(value)
  return value and "True" or "False"
end

moosub.command {
  name = "adjust_playback_speed",
  description = "adjust the playback speed by a relative amount",
  run = function(cx, args)
    local delta = float(required_word(args, "a delta"))
    cx:set_playback({ speed = cx:playback().speed + delta * (args.count or 1) })
  end,
}

moosub.command {
  name = "reset_playback_speed",
  description = "reset the playback speed to 1.0",
  run = function(cx, args)
    no_args(args)
    cx:set_playback({ speed = 1.0 })
  end,
}

moosub.command {
  name = "adjust_volume",
  description = "adjust the playback volume by a relative amount",
  run = function(cx, args)
    local delta = integer(required_word(args, "a delta"))
    cx:set_playback({ volume = cx:playback().volume + delta * (args.count or 1) })
  end,
}

moosub.command {
  name = "toggle_mute",
  description = "toggle whether playback audio is muted",
  run = function(cx, args)
    no_args(args)
    cx:set_playback({ muted = not cx:playback().muted })
  end,
}

moosub.command {
  name = "volume",
  description = "show or set the playback volume",
  run = function(cx, args)
    local word = optional_word(args)
    if word then cx:set_playback({ volume = integer(word) }) end
    cx:flash(("volume=%d"):format(cx:playback().volume))
  end,
}

moosub.command {
  name = "speed",
  description = "show or set the playback speed",
  run = function(cx, args)
    local word = optional_word(args)
    if word then cx:set_playback({ speed = float(word) }) end
    cx:flash(("speed=%.2f"):format(cx:playback().speed))
  end,
}

moosub.command {
  name = "mute",
  description = "show, set, or toggle whether playback audio is muted",
  run = function(cx, args)
    local word = optional_word(args)
    if word == "--toggle" then
      cx:set_playback({ muted = not cx:playback().muted })
    elseif word == "0" or word == "1" then
      cx:set_playback({ muted = word == "1" })
    elseif word then
      moosub.usage(("expected 0, 1 or --toggle, got %s"):format(word))
    end
    cx:flash("muted=" .. python_bool(cx:playback().muted))
  end,
}

moosub.command {
  name = "unmute",
  description = "unmute playback audio",
  run = function(cx, args)
    no_args(args)
    cx:set_playback({ muted = false })
    cx:flash("muted=False")
  end,
}
