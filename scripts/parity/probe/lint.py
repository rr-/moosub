"""A made-up lint for the parity harness's probe fixture: each rule finds
something in probe.bsub, so a match proves more than both sides finding
nothing. lint.lua is the same lint in Lua."""

import re
from collections.abc import Iterator

from bubblesub2.problems import LineContext, Problem

ACTOR_STYLES = {"Sign": "Signs", "Narrator": "Default"}


def lint(context: LineContext) -> Iterator[Problem]:
    line = context.line
    if line.kind == "Comment":
        return
    wanted = ACTOR_STYLES.get(line.actor)
    if wanted and line.style != wanted:
        yield Problem(0, 0, f"{line.actor} goes in {wanted} ({line.style})")
    for match in re.finditer("  ", line.text):
        yield Problem(match.start(), match.end(), "double space", " ")
    if context.language.startswith("pl"):
        for match in re.finditer(r"\.\.\.", line.text):
            yield Problem(match.start(), match.end(), "three dots", "…")
    lines = context.lines
    if context.index + 1 < len(lines):
        after = lines[context.index + 1]
        if (
            after.kind != "Comment"
            and after.style == line.style
            and after.start_time_ms < line.end_time_ms
        ):
            yield Problem(0, 0, f"overlaps line {context.index + 2}")
