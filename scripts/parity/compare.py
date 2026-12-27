"""Compare py_run.py's results with moosub's, case by case.

    python3 scripts/parity/compare.py py.jsonl moosub.jsonl

Problems must match exactly. Events match field by field, their text tag
by tag, with numbers allowed to differ by a tolerance (Lua and Python
round differently in the last digits): drawing and \\clip coordinates by
0.01, colours and alpha by 1 a channel, \\pos and \\move by 0.05, others
not at all. Prints every mismatch, then a table of times; exits 1 if
anything differs or a case is missing on one side.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter
from pathlib import Path

NUMBER = re.compile(r"-?\d+(?:\.\d+)?")
COLOR = re.compile(r"&H([0-9A-Fa-f]+)&")
# text, tags and drawings: a token is a tag, or a run of other text
TOKEN = re.compile(r"\{[^}]*\}|[^{]+")
TAG = re.compile(r"\\(\d?[a-z]+)")
TOLERANCES = {"clip": 0.01, "iclip": 0.01, "pos": 0.05, "move": 0.05, "org": 0.05}
DRAWING = 0.01


def read(path: Path) -> dict[str, dict[str, object]]:
    results = {}
    for line in path.read_text().splitlines():
        if line.strip():
            result = json.loads(line)
            results[result["case"]] = result
    return results


def colors_match(a: str, b: str) -> bool:
    x, y = COLOR.findall(a), COLOR.findall(b)
    if len(x) != len(y):
        return False
    for p, q in zip(x, y, strict=True):
        p, q = int(p, 16), int(q, 16)
        if any(abs((p >> s & 255) - (q >> s & 255)) > 1 for s in (0, 8, 16, 24)):
            return False
    return COLOR.sub("&H&", a) == COLOR.sub("&H&", b)


def numbers_match(a: str, b: str, tolerance: float) -> bool:
    x, y = NUMBER.findall(a), NUMBER.findall(b)
    if len(x) != len(y) or NUMBER.sub("0", a) != NUMBER.sub("0", b):
        return False
    return all(abs(float(p) - float(q)) <= tolerance for p, q in zip(x, y, strict=True))


def tag_match(a: str, b: str) -> bool:
    """One override tag, without its backslash: `pos(1,2)`, `3c&HFF&`."""
    if a == b:
        return True
    name = TAG.match("\\" + a)
    if name is None or COLOR.search(a):
        return colors_match(a, b)
    tolerance = TOLERANCES.get(name[1], 0)
    if name[1] in ("clip", "iclip") and not NUMBER.fullmatch(
        a.split("(")[-1].split(",")[0].rstrip(")")
    ):
        tolerance = DRAWING
    return numbers_match(a, b, tolerance)


def block_match(a: str, b: str) -> bool:
    x, y = a.strip("{}").split("\\"), b.strip("{}").split("\\")
    return len(x) == len(y) and all(tag_match(p, q) for p, q in zip(x, y, strict=True))


def text_match(a: str, b: str, drawing: bool) -> bool:
    x, y = TOKEN.findall(a), TOKEN.findall(b)
    if len(x) != len(y):
        return False
    for p, q in zip(x, y, strict=True):
        if p.startswith("{") != q.startswith("{"):
            return False
        if p.startswith("{"):
            if not block_match(p, q):
                return False
            drawing = bool(re.search(r"\\p[1-9]", p)) or (drawing and "\\p0" not in p)
        elif p != q and not (drawing and numbers_match(p, q, DRAWING)):
            return False
    return True


def event_mismatches(a: dict[str, object], b: dict[str, object]) -> list[str]:
    found = []
    for key in sorted(set(a) | set(b)):
        x, y = a.get(key), b.get(key)
        same = text_match(str(x), str(y), False) if key == "text" else x == y
        if not same:
            found.append(f"{key}: py {x!r}\n{' ' * (len(key) + 6)}lua {y!r}")
    return found


def mismatches(py: dict[str, object], lua: dict[str, object]) -> list[str]:
    found = []
    if py.get("errors") or lua.get("errors"):
        found.append(f"errors: py {py.get('errors')} lua {lua.get('errors')}")
    if "problems" in py or "problems" in lua:
        # as multisets: a problem reported twice on one side is a mismatch
        p = Counter(tuple(x) for x in py.get("problems", []))
        q = Counter(tuple(x) for x in lua.get("problems", []))
        found += [f"only in py: {x}" for x in sorted((p - q).elements(), key=str)]
        found += [f"only in lua: {x}" for x in sorted((q - p).elements(), key=str)]
        return found
    events_p, events_q = py.get("events", []), lua.get("events", [])
    if len(events_p) != len(events_q):
        found.append(f"{len(events_p)} events in py, {len(events_q)} in lua")
    for n, (a, b) in enumerate(zip(events_p, events_q, strict=False), 1):
        found += [f"event {n}: {m}" for m in event_mismatches(a, b)]
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("py", type=Path)
    parser.add_argument("lua", type=Path)
    args = parser.parse_args()
    py, lua = read(args.py), read(args.lua)
    missing = 0
    differ = 0
    rows = []
    for case in list(py) + [c for c in lua if c not in py]:
        if case not in py or case not in lua:
            print(f"{case}: only in {'py' if case in py else 'lua'}")
            missing += 1
            continue
        found = mismatches(py[case], lua[case])
        if found:
            differ += 1
            print(f"{case}:")
            for line in found:
                print(f"  {line}")
        rows.append((case, py[case], lua[case]))
    print(
        f"\n{'case':<32} {'py cold':>9} {'lua cold':>9} {'py warm':>9} {'lua warm':>9}"
    )
    total = [0.0, 0.0, 0.0, 0.0]
    for case, p, q in rows:
        times = [p["ms_cold"], q["ms_cold"], p["ms_warm"], q["ms_warm"]]
        total = [t + float(x) for t, x in zip(total, times, strict=True)]
        print(f"{case:<32} " + " ".join(f"{float(t):9.1f}" for t in times))
    print(f"{'total':<32} " + " ".join(f"{t:9.1f}" for t in total))
    if total[1] and total[3]:
        print(
            f"speedup: cold {total[0] / total[1]:.1f}x, warm {total[2] / total[3]:.1f}x"
        )
    # a missing case has no row, so it counts against the total only
    print(f"\n{len(rows) - differ} of {len(py.keys() | lua.keys())} cases match")
    if missing:
        print(f"{missing} cases ran on one side only")
    sys.exit(1 if missing or differ else 0)


if __name__ == "__main__":
    main()
