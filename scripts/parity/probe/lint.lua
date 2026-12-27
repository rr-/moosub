-- A made-up lint for the parity harness's probe fixture: each rule finds
-- something in probe.bsub, so a match proves more than both sides
-- finding nothing. lint.py is the same lint in Python.

ACTOR_STYLES = {Sign = "Signs", Narrator = "Default"}

--- Every match of the plain string `needle` in `text`, as problems.
---@param found moosub.Problem[]
local function each(found, text, needle, message, fix)
  local init = 1
  while true do
    local first, last = text:find(needle, init, true)
    if not first then
      return
    end
    found[#found + 1] = {first = first, last = last, message = message, fix = fix}
    init = last + 1
  end
end

---@param context moosub.LintContext
---@return moosub.Problem[]
function lint(context)
  local line = context.line
  local found = {}
  if line.kind == "Comment" then
    return found
  end
  local wanted = ACTOR_STYLES[line.actor]
  if wanted and line.style ~= wanted then
    local message = string.format("%s goes in %s (%s)", line.actor, wanted, line.style)
    found[#found + 1] = {first = 1, last = 0, message = message}
  end
  each(found, line.text, "  ", "double space", " ")
  if context.language:sub(1, 2) == "pl" then
    each(found, line.text, "...", "three dots", "…")
  end
  local after = context.lines[context.index + 1]
  if after and after.kind ~= "Comment" and after.style == line.style
      and after.start_time < line.end_time then
    local message = string.format("overlaps line %d", context.index + 1)
    found[#found + 1] = {first = 1, last = 0, message = message}
  end
  return found
end
