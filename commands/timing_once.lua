-- :timing_once (<c-t>): one key in timing mode, then back to the mode before.

moosub.command {
  name = "timing_once",
  description = "run one timing-mode key, then go back to the mode before",
  args = {},
  run = function(cx) cx:enter_timing_once() end,
}
