#!/usr/bin/env python3
"""Writes the goldens moosub's argparse port is tested against: what
Python's own argparse makes of each case below, run with the options
bubblesub2's commands use (no abbreviations, no -h).

    python3 scripts/argparse_golden.py > crates/moosub-core/src/cmd/argparse/golden.json

Run with the Python bubblesub2 runs on (3.13): argparse's wording changes
between versions.
"""

import argparse
import json
import sys


def time_type(text: str) -> str:
    """A stand-in for bubblesub2's time_arg_type: refuses words with an x."""
    if "x" in text:
        raise argparse.ArgumentTypeError(f"invalid time {text!r}")
    return text


def color_type(text: str) -> str:
    """fade_commands.py's parse_fade_color, which a command's own type
    function stands for."""
    named = {"black": "101010", "white": "FFFFFF"}.get(text.lower())
    if named is not None:
        return named
    digits = text.removeprefix("#")
    if len(digits) != 6:
        raise argparse.ArgumentTypeError(f"unknown color {text!r}")
    try:
        int(digits, 16)
    except ValueError:
        raise argparse.ArgumentTypeError(f"unknown color {text!r}") from None
    return digits.upper()


TYPES = {"int": int, "float": float, "time": time_type, "color": color_type}


class Parser(argparse.ArgumentParser):
    def error(self, message: str):
        raise ValueError(message)


def add(target, spec: dict) -> None:
    kwargs = {k: v for k, v in spec.items() if k != "names"}
    if "type" in kwargs:
        kwargs["type"] = TYPES[kwargs["type"]]
    if kwargs.get("nargs") == "...":
        kwargs["nargs"] = argparse.REMAINDER
    target.add_argument(*spec["names"], **kwargs)


def build(prog: str, args: list) -> Parser:
    parser = Parser(prog=prog, add_help=False, allow_abbrev=False)
    for spec in args:
        if "group" in spec:
            group = parser.add_mutually_exclusive_group(required=spec.get("required", False))
            for member in spec["group"]:
                add(group, member)
        else:
            add(parser, spec)
    return parser


def flag(*names: str) -> dict:
    return {"names": list(names), "action": "store_true"}


def edge_group() -> dict:
    return {"group": [flag("--start"), flag("--end")], "required": True}


PARSERS = {
    "sub_shift_time": [
        {"names": ["delta"], "type": "int"},
        {"group": [flag("--frames"), flag("--ms")], "required": True},
        edge_group(),
    ],
    "snap": [edge_group(), {"group": [flag("--prev"), flag("--next")], "required": True}],
    "sub_set_time": [edge_group(), flag("--chain")],
    "sort_subs": [
        {"names": ["field"], "choices": ["actor", "end", "layer", "start", "style"]},
        flag("--reverse"),
    ],
    "move": [{"names": ["delta"], "type": "int", "choices": [-1, 1]}],
    "valued": [
        {"names": ["--text"]},
        {"names": ["--times"], "type": "int", "default": 1},
        {"names": ["--ratio"], "type": "float"},
        {"names": ["--when"], "type": "time"},
        {"names": ["--side"], "choices": ["in", "out", "both"], "required": True},
    ],
    "nargs": [
        {"names": ["first"]},
        {"names": ["maybe"], "nargs": "?", "default": "dflt"},
        {"names": ["rest"], "nargs": "*"},
    ],
    "plus": [{"names": ["words"], "nargs": "+"}, flag("--all")],
    "remainder": [{"names": ["motion_name"]}, {"names": ["motion_args"], "nargs": "..."}],
    "optional": [{"names": ["count"], "type": "int", "nargs": "?", "choices": [0, 1]}],
    "fade": [
        {"names": ["mode"], "choices": ["in", "out", "both"]},
        {"names": ["duration"], "type": "int"},
        {"names": ["-c", "--color"], "type": "color", "default": "101010"},
    ],
    "mute": [
        {
            "group": [
                {"names": ["value"], "type": "int", "choices": [0, 1], "nargs": "?"},
                flag("--toggle"),
            ],
            "required": False,
        }
    ],
    "speed": [{"names": ["value"], "type": "float", "nargs": "?"}],
    "short": [flag("-a"), flag("-b", "--bee"), {"names": ["-n"], "type": "int"}],
    "metavar": [
        {"names": ["--to"], "metavar": "PTS", "type": "int"},
        {"names": ["name"], "metavar": "NAME"},
        {"names": ["--dest-name"], "dest": "other"},
    ],
}

CASES = {
    "sub_shift_time": [
        "100 --ms --start", "-100 --frames --end", "--start --ms 5", "--ms --start",
        "x --ms --start", "1 2 --ms --start", "1 --ms --frames --start", "1 --start",
        "1 --ms", "1 --ms --start --bogus", "1 --ms --start=3", "1 --ms -x --start", "",
        "1 --ms --start --start",
    ],
    "snap": ["--end --prev", "--end", "--prev --start --next", ""],
    "sub_set_time": ["--start", "--end --chain", "--chain", "extra --start"],
    "sort_subs": ["start", "end --reverse", "bogus", "", "start end"],
    "move": ["1", "-1", "2", "x", ""],
    "valued": [
        "--side in", "--side=out --text hi --times 3 --ratio 1.5 --when 3s",
        "--side up", "--text", "--text --side in", "--times x --side in",
        "--ratio y --side in", "--when 1x --side in", "--side in --times=-2",
        "--side in --text=", "--side in --text -5", "--side in --times 2 --times 4",
        "",
    ],
    "nargs": ["a", "a b", "a b c d", "", "-- -a -b"],
    "plus": ["a", "a b --all", "--all", "", "--all a"],
    "remainder": ["first", "first --x 1 -y", "", "first -- a"],
    "optional": ["", "1", "2", "x"],
    "fade": [
        "in 300", "out 300 -c white", "both 300 --color=#a0b0c0", "in 300 --color abc",
        "in 300 -c", "up 300", "in x", "in", "in 300 -cwhite", "in -300",
        "in 300 -c=white",
    ],
    "mute": ["", "1", "--toggle", "1 --toggle", "--toggle 1", "2", "0 1"],
    "speed": ["", "1.5", "-2", "x", "1_0"],
    "short": [
        "-ab", "-bab", "-an3", "-a3", "-n3", "-n=3", "-a=1", "-abn", "-abn 4", "-n -3",
        "--bee=1", "-ax", "-n", "-bb",
    ],
    "metavar": ["n", "", "n --to x", "n --dest-name v", "n --to"],
}


def main() -> None:
    out = []
    for prog, specs in PARSERS.items():
        parser = build(prog, specs)
        usage = parser.format_usage().strip().removeprefix("usage: ")
        for line in CASES[prog]:
            argv = line.split()
            case = {"parser": prog, "argv": argv, "usage": usage}
            try:
                case["ok"] = vars(parser.parse_args(argv))
            except ValueError as exc:
                case["error"] = str(exc)
            out.append(case)
    json.dump({"parsers": PARSERS, "cases": out}, sys.stdout, indent=1)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
