-- Flags doubled spaces (the fix is one space) and lines whose style
-- the document doesn't have (no fix: the whole line is marked).
---@param context moosub.LintContext
---@return moosub.Problem[]
function lint(context)
  local line = context.line
  local problems = {}
  local from = 1
  while true do
    local first, last = line.text:find("  +", from)
    if not first then break end
    problems[#problems + 1] =
      {first = first, last = last, message = "doubled space", fix = " "}
    from = last + 1
  end
  if not context.styles[line.style] then
    problems[#problems + 1] =
      {first = 1, last = #line.text, message = "no style " .. line.style}
  end
  return problems
end
