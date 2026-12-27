"""Run bubblesub2's document scripts on the parity cases; JSON lines out.

    bubblesub2/.venv/bin/python -I scripts/parity/py_run.py CASES ROOT \
        --cache DIR > py.jsonl

CASES lists one case a line (`#` starts a comment), each a document under
ROOT and what to run in it:

- `01.bsub:33 en`: the postprocess of the event the file's line 33 is in
  (its first line or one of its fields), exported in `en`;
- `01.bsub lint`: the document's own `lint` on each of its lines.

A postprocess case runs twice, each with a new ScriptRunner and with
XDG_CACHE_HOME at DIR/py_run: cold (emptied first: no frames, no results)
and warm (only the `postprocess/` results deleted, the frames kept). A
lint case runs cold (a new runner, compiling the scripts) then warm (the
same runner again). Each prints one JSON object:

    {"case": ..., "events": [...] or "problems": [...],
     "errors": [...], "ms_cold": ..., "ms_warm": ...}

Documents are only read, in place; nothing is written under ROOT.
`--scripts-override FILE` runs FILE's Python in place of every
document's own scripts (and their includes'), to try a variant of them
without editing the documents.
`moosub run ROOT --bench-postprocess CASES --cache DIR` prints the same objects, and
`compare.py` compares the two.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sys
import time
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from unittest.mock import patch

# bubblesub2 isn't installed in its own venv, and -I leaves the working
# directory off the path: import it from the checkout whose venv runs this
# (`<checkout>/.venv/bin/python`), so these imports must follow
sys.path.insert(0, str(Path(sys.executable).parents[2]))

from bubblesub2.document import Document
from bubblesub2.headless import open_session
from bubblesub2.includes import styles_in_effect
from bubblesub2.problems import DOCUMENT_CHECKER, LineContext, _clamped
from bubblesub2.script_cache import ScriptCache
from bubblesub2.scripting import ScriptRunner

CASE = re.compile(r"^(?P<file>\S+?)(?::(?P<line>\d+))?\s+(?P<what>\S+)$")


@dataclass(frozen=True)
class Case:
    text: str
    file: str
    line: int | None
    # a language for a postprocess case, "lint" for a lint case
    what: str


def read_cases(path: Path) -> list[Case]:
    cases = []
    for number, raw in enumerate(path.read_text().splitlines(), 1):
        text = raw.split("#", 1)[0].strip()
        if not text:
            continue
        match = CASE.match(text)
        if match is None or (match["line"] is None) != (match["what"] == "lint"):
            sys.exit(f"{path}:{number}: not FILE:LINE LANGUAGE or FILE lint: {raw!r}")
        line = None if match["line"] is None else int(match["line"])
        cases.append(Case(" ".join(text.split()), match["file"], line, match["what"]))
    return cases


def event_starts(text: str) -> list[int]:
    """The file line (from 1) each event of a .bsub starts at: in
    [Events], each line that isn't blank and isn't indented."""
    starts = []
    events = False
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith("["):
            events = line.strip() == "[Events]"
        elif events and line.strip() and not line[0].isspace():
            starts.append(number)
    return starts


def event_index(path: Path, line: int, count: int) -> int:
    starts = event_starts(path.read_text())
    if len(starts) != count:
        sys.exit(f"{path}: {len(starts)} event starts for {count} events")
    index = sum(1 for start in starts if start <= line) - 1
    if index < 0:
        sys.exit(f"{path}:{line}: before the first event")
    return index


def event_json(line: Any) -> dict[str, object]:
    return {
        "text": line.text.replace("\n", "\\N"),
        "start": line.start_time_ms,
        "end": line.end_time_ms,
        "style": line.style,
        "actor": line.actor,
        "layer": line.layer,
        "margin_l": line.margin_l,
        "margin_r": line.margin_r,
        "margin_v": line.margin_v,
        "effect": line.effect,
    }


def runner_at(cache: Path, errors: list[str]) -> ScriptRunner:
    runner = ScriptRunner(cache=ScriptCache(cache / "bubblesub2" / "postprocess"))
    runner.trust_all = True
    runner.failed.subscribe(errors.append)
    return runner


def postprocess(
    document: Document, index: int, language: str, cache: Path
) -> dict[str, object]:
    line = document.subs.lines[index]
    errors: list[str] = []
    shutil.rmtree(cache, ignore_errors=True)
    cache.mkdir(parents=True)
    times = []
    events: list[Any] = []
    for _ in ("cold", "warm"):
        shutil.rmtree(cache / "bubblesub2" / "postprocess", ignore_errors=True)
        runner = runner_at(cache, errors)
        began = time.perf_counter()
        events = runner.expand(document, line, language)
        times.append((time.perf_counter() - began) * 1000)
    return {
        "events": [event_json(event) for event in events],
        "errors": sorted(set(errors)),
        "ms_cold": round(times[0], 3),
        "ms_warm": round(times[1], 3),
    }


def lint(document: Document, language: str, cache: Path) -> dict[str, object]:
    errors: list[str] = []
    runner = runner_at(cache, errors)
    lines = document.subs.lines
    styles = {style.name: style for style in styles_in_effect(document)}
    times = []
    found: list[list[object]] = []
    for _ in ("cold", "warm"):
        began = time.perf_counter()
        checker = runner.document_function(document, DOCUMENT_CHECKER)
        found = []
        for index, line in enumerate(lines):
            if checker is None:
                break
            context = LineContext(
                lines=lines,
                index=index,
                language=language,
                styles=styles,
                script_info=document.script_info,
                scene_changes_ms=(),
                frame_times_ms=(),
                document=document,
            )
            try:
                problems = [_clamped(p, len(line.text)) for p in checker(context)]
            # the editor logs a failing checker, whatever it raises
            except Exception as exc:  # noqa: BLE001
                errors.append(f"Line checker failed: {exc}")
                continue
            for p in sorted(problems, key=lambda p: (p.start, p.end)):
                found.append([index + 1, p.start, p.end, p.message, p.fix])
        times.append((time.perf_counter() - began) * 1000)
        if checker is None:
            errors.append("no lint in the scripts, or they don't load")
    return {
        "problems": found,
        "errors": sorted(set(errors)),
        "ms_cold": round(times[0], 3),
        "ms_warm": round(times[1], 3),
    }


def run(cases: list[Case], root: Path, cache: Path) -> Iterator[dict[str, object]]:
    by_file: dict[str, list[Case]] = {}
    for case in cases:
        by_file.setdefault(case.file, []).append(case)
    for file, wanted in by_file.items():
        path = root / file
        with open_session([path], plugins=False) as bsub:
            document = bsub.session.active_document
            assert document is not None
            for case in wanted:
                if case.line is None:
                    result = lint(document, bsub.editor.problem_language(), cache)
                else:
                    count = len(document.subs.lines)
                    index = event_index(path, case.line, count)
                    result = postprocess(document, index, case.what, cache)
                yield {"case": case.text, **result}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("cases", type=Path)
    parser.add_argument("root", type=Path, help="the documents' directory")
    parser.add_argument(
        "--cache",
        type=Path,
        required=True,
        help="a scratch directory; XDG_CACHE_HOME is its py_run/, emptied as it goes",
    )
    parser.add_argument(
        "--scripts-override",
        type=Path,
        help="Python to run in place of the documents' own scripts",
    )
    args = parser.parse_args()
    # only our own directory in it is ever emptied
    cache = args.cache.resolve() / "py_run"
    cache.mkdir(parents=True, exist_ok=True)
    # bubblesub2 reads it as it goes (frames, bands), never at import
    os.environ["XDG_CACHE_HOME"] = str(cache)
    cases = read_cases(args.cases)
    if args.scripts_override is None:
        results = run(cases, args.root, cache)
    else:
        source = args.scripts_override.read_text()
        with patch("bubblesub2.scripting.runnable_source", return_value=source):
            results = list(run(cases, args.root, cache))
    for result in results:
        print(json.dumps(result, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
