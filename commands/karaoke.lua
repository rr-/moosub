-- Karaoke: :sub_split_karaoke and :sub_merge_karaoke, which cut lines at
-- their \k tags and join lines with \k tags between them.

-- `ms` in centiseconds, halves to even as Python's round does.
local function centiseconds(ms)
  local whole, rest = ms // 10, ms % 10
  if rest > 5 or (rest == 5 and whole % 2 == 1) then whole = whole + 1 end
  return whole
end

moosub.command {
  name = "sub_split_karaoke",
  description = "split the selected subtitles on their karaoke (\\k) tags",
  args = {},
  run = function(cx)
    local first, last = cx:range()
    if not first then return end
    local split_any = false
    -- from the end, so the pieces put in don't move the lines to come
    for i = last, first, -1 do
      local line = cx:line(i)
      local durations, texts = moosub.split_karaoke(line.text)
      if durations then
        split_any = true
        local pieces = {}
        local time = line.start_time
        for n, duration in ipairs(durations) do
          local stop = math.min(line.end_time, time + duration)
          pieces[n] = { start_time = time, end_time = stop, text = texts[n] }
          time = stop
        end
        cx:split_line(i, pieces)
      end
    end
    if not split_any then moosub.fail("No karaoke tags to split") end
    cx:set_visual()
    cx:set_current(first)
    cx:clear_flash()
  end,
}

moosub.command {
  name = "sub_merge_karaoke",
  description = "merge the selected subtitles, adding karaoke tags between them",
  range = true,
  args = {},
  run = function(cx)
    if cx:count() == 0 then return end
    local first, last = cx:visual()
    if not first then moosub.fail("No visual selection") end
    if first == last then moosub.fail("Only 1 row selected, nothing to merge") end
    local text, note = {}, {}
    for i = first, last do
      local line = cx:line(i)
      local ms = line.end_time - line.start_time
      text[#text + 1] = ("{\\k%d}%s"):format(centiseconds(ms), line.text)
      note[#note + 1] = line.note
    end
    cx:merge_lines(first, last, table.concat(text), table.concat(note))
    cx:set_visual()
    cx:set_current(first)
    cx:clear_flash()
  end,
}
