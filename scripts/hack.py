#!/usr/bin/env python3
"""Lists the dependency features moosub-hack must pin.

Builds of one member (`cargo test -p moosub-core`) and of the workspace
must enable the same features of every dependency, or switching between
them recompiles the dependencies and everything above them. For each
member this compares `cargo tree`'s features with the workspace's and
prints every dependency whose features differ, with the workspace's set:
add those to crates/moosub-hack/Cargo.toml. With --check, exits 1 when
there are any.

moosub-splash is left out: it is a separate small binary that starts
before the editor, and pinning the workspace's features into it would
build the editor's whole dependency set into the splash.
"""

import json
import subprocess
import sys

Features = dict[tuple[str, str], set[str]]

EXEMPT = {"moosub-splash"}


def tree(*selection: str) -> Features:
    """Each package's features under `selection`, as `cargo tree` prints them."""
    out = subprocess.run(
        ["cargo", "tree", "-q", *selection, "-e", "features,normal,build",
         "--prefix", "none", "-f", "{p} {f}"],
        check=True, capture_output=True, text=True,
    ).stdout
    found: Features = {}
    for line in out.splitlines():
        words = line.replace(" (*)", "").split()
        if len(words) < 2 or not words[1].startswith("v"):
            continue
        features = {
            feature
            for word in words[2:]
            if not word.startswith("(")
            for feature in word.split(",")
        }
        found.setdefault((words[0], words[1]), set()).update(features)
    return found


def members() -> list[str]:
    """The workspace's members, by name."""
    out = subprocess.run(
        ["cargo", "metadata", "-q", "--no-deps", "--format-version", "1"],
        check=True, capture_output=True, text=True,
    ).stdout
    return [
        package["name"]
        for package in json.loads(out)["packages"]
        if package["name"] not in EXEMPT
    ]


def main() -> int:
    workspace = tree("--workspace")
    stale: Features = {}
    for member in members():
        for package, features in tree("-p", member).items():
            if features != workspace.get(package, set()):
                stale[package] = workspace.get(package, set())
    for (name, version), features in sorted(stale.items()):
        print(f"{name} {version}: {', '.join(sorted(features))}")
    return 1 if stale and "--check" in sys.argv else 0


if __name__ == "__main__":
    sys.exit(main())
