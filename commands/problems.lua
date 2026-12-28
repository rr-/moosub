-- The problems the checkers find: :lint lists them.

-- How much of the text around a problem :lint shows, in characters.
local EXCERPT_RADIUS = 18

-- `text` around the span first..last (bytes), cut at EXCERPT_RADIUS
-- characters either side with "…", hard breaks shown as "⏎".
local function excerpt(text, first, last)
  local before = utf8.len(text, 1, first - 1)
  local through = utf8.len(text, 1, last)
  local total = utf8.len(text)
  local start = math.max(before - EXCERPT_RADIUS, 0)
  local stop = math.min(through + EXCERPT_RADIUS, total)
  local from = utf8.offset(text, start + 1)
  local to = utf8.offset(text, stop + 1) - 1
  local body = text:sub(from, to):gsub("\n", "⏎")
  return (start > 0 and "…" or "") .. body .. (stop < total and "…" or "")
end

-- :lint: every problem in the document, one row each.
moosub.command {
  name = "lint",
  description = "list every problem the checkers find",
  args = {},
  run = function(cx)
    local rows = {}
    for _, found in ipairs(cx:problems()) do
      rows[#rows + 1] = ("%4d  %s%s  %s"):format(
        found.line,
        found.message,
        found.fix and "  [fix]" or "",
        excerpt(cx:line(found.line).text, found.first, found.last)
      )
    end
    local title = ("Problems (%d)"):format(#rows)
    if #rows == 0 then rows[1] = "no problems" end
    cx:show_list(title, rows)
  end,
}
