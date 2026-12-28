-- :set and :unset: show and change settings.

-- A setting's description, or the failure for an unknown one.
local function describe(cx, name)
  local info = cx:describe_setting(name)
  if not info then moosub.fail("Unknown setting: " .. name) end
  return info
end

-- Flashes a setting as `:set name?` shows it.
local function flash_setting(cx, name)
  local info = describe(cx, name)
  cx:flash(info.text .. (info.restart and " (takes effect after a restart)" or ""))
end

-- Sets `name` to the text `value`, failing with the setting's own
-- message when it takes no such value.
local function assign(cx, name, value)
  local ok, err = pcall(cx.set_setting, cx, name, value)
  if not ok then
    -- the error's first line: the rest is Lua's traceback
    moosub.fail((tostring(err):match("^[^\n]*"):gsub("^runtime error: ", "")))
  end
  flash_setting(cx, name)
end

-- One word of `:set`: X, noX, X!, invX, X?, X&, X=value.
local function apply(cx, arg)
  local name, value = arg:match("^([^=]*)=(.*)$")
  if name then return assign(cx, name, value) end
  local last = arg:sub(-1)
  if last == "?" then
    name = arg:sub(1, -2)
    describe(cx, name)
  elseif last == "&" then
    name = arg:sub(1, -2)
    describe(cx, name)
    cx:reset_setting(name)
  elseif last == "!" or arg:sub(1, 3) == "inv" then
    name = last == "!" and arg:sub(1, -2) or arg:sub(4)
    if not describe(cx, name).boolean then
      moosub.fail("Not an on/off setting: " .. name)
    end
    cx:set_setting(name, not cx:setting(name))
  else
    local stripped = arg:sub(1, 2) == "no" and cx:describe_setting(arg:sub(3))
    if stripped and stripped.boolean then
      name = arg:sub(3)
      cx:set_setting(name, false)
    else
      name = arg
      if describe(cx, name).boolean then cx:set_setting(name, true) end
    end
  end
  flash_setting(cx, name)
end

-- Lists the settings `names` as rows of `name=value`.
local function list(cx, title, names)
  local rows = {}
  for _, name in ipairs(names) do
    rows[#rows + 1] = cx:describe_setting(name).text
  end
  cx:show_list(title, rows)
end

moosub.command {
  name = "set",
  description = "show or change settings, as vim's :set: alone lists the changed "
    .. "ones, `all` every one; X turns an on/off one on, noX off, X! or "
    .. "invX toggles, X? shows, X& resets, X=value or X value sets",
  args = { { "words", nargs = "..." } },
  complete = { "all", table.unpack(moosub.setting_names()) },
  run = function(cx, args)
    local words = args.words
    if #words == 0 then
      local changed = {}
      for _, name in ipairs(moosub.setting_names()) do
        if cx:describe_setting(name).changed then changed[#changed + 1] = name end
      end
      if #changed == 0 then
        cx:flash("No settings changed from their defaults")
      else
        list(cx, "Changed settings", changed)
      end
    elseif #words == 1 and words[1] == "all" then
      list(cx, "All settings", moosub.setting_names())
    elseif #words == 2 and not words[1]:find("=", 1, true) and not words[2]:find("=", 1, true) then
      assign(cx, words[1], words[2])
    else
      for _, word in ipairs(words) do apply(cx, word) end
    end
  end,
}

moosub.command {
  name = "unset",
  description = "reset a setting to its default value",
  args = { { "words", nargs = "..." } },
  complete = moosub.setting_names(),
  run = function(cx, args)
    if #args.words ~= 1 then moosub.fail("Usage: unset <setting>") end
    local name = args.words[1]
    describe(cx, name)
    cx:reset_setting(name)
    flash_setting(cx, name)
  end,
}
