#!/usr/bin/env bash
# The per-commit check: formatting, lints, docs, tests' build, licences
# and unused dependencies. Stops at the first problem.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

step() { printf '== %s\n' "$*"; }

step rustfmt
cargo fmt --all --check

step clippy
cargo clippy --workspace --all-targets --locked -- -D warnings

step rustdoc
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked --quiet

step typos
typos

step cargo-deny
cargo deny --log-level error check

step cargo-shear
cargo shear

for spike in spikes/*/; do
	[ -f "$spike/Cargo.toml" ] || continue
	step "spike ${spike%/}"
	(
		cd "$spike"
		cargo fmt --check
		cargo clippy --all-targets --locked -- -D warnings
	)
done

step ok
