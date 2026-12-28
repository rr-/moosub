-- The waveform's zoom and scroll, which are only settings: :zoom_waveform,
-- :reset_waveform_zoom and :scroll_waveform.

moosub.command {
  name = "zoom_waveform",
  description = "zoom the waveform view by a relative time span",
  args = {
    { "delta", type = "int" },
    { one_of = { "--seconds", "--centiseconds" }, required = true },
  },
  run = function(cx, args)
    local step = args.seconds and 1000 or 10
    local delta = args.delta * step * (args.count or 1)
    cx:set_setting("waveform_span_ms", cx:setting("waveform_span_ms") + delta)
  end,
}

moosub.command {
  name = "reset_waveform_zoom",
  description = "reset the waveform view's zoom and scroll to the defaults",
  args = {},
  run = function(cx)
    cx:reset_setting("waveform_span_ms")
    cx:reset_setting("waveform_scroll_offset_ms")
  end,
}

-- Rust's f64::round_ties_even, as Python's round: halves go to even.
local function round_ms(value)
  local floor = math.floor(value)
  local rest = value - floor
  if rest > 0.5 or (rest == 0.5 and floor % 2 == 1) then floor = floor + 1 end
  return math.tointeger(floor)
end

moosub.command {
  name = "scroll_waveform",
  description = "scroll the waveform by a fraction of its visible span",
  args = { { "fraction", type = "float" } },
  run = function(cx, args)
    local fraction = args.fraction
    if fraction ~= fraction or fraction == math.huge or fraction == -math.huge then
      moosub.usage("not a finite number: " .. fraction)
    end
    local delta = round_ms(cx:setting("waveform_span_ms") * (fraction * (args.count or 1)))
    cx:set_setting(
      "waveform_scroll_offset_ms",
      cx:setting("waveform_scroll_offset_ms") + delta
    )
  end,
}
