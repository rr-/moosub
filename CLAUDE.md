# moosub

A Rust port of bubblesub2 (`~/work/priv/bubblesub2`, the reference;
read it, never edit it). Plugins and document scripts are Lua (mlua).

## Layout

- `crates/moosub-core`: editor core, no UI, no media backend. The
  headless closure of bubblesub2 ports here first, leaves first.
- Frontends and the media backend (ffmpeg + libass, statically linked)
  come later as their own crates.

## Porting

- Port behaviour, not structure: keep bubblesub2's semantics and its
  test cases, but write idiomatic Rust (enums over class hierarchies,
  ids into arenas over shared mutable graphs).
- Port each Python module's tests alongside it; name the Python source
  in the module doc (`//! Port of bubblesub2/undo.py.`).
- Every round adds memory-usage tests in
  `crates/moosub-core/tests/memory/<round>.rs` (a module of the one memory
  binary, declared in its `main.rs`) using the counting
  allocator in `tests/memory/common.rs` (`measure()` returns peak,
  retained and allocation counts). Assert budgets that would catch a
  regression, such as bytes per line or no allocation on a read path.
- After each round a critic scores the borrow patterns against
  `docs/BORROW_RUBRIC.md`.
  Its reports are local-only: untracked, excluded via
  `.git/info/exclude`, and kept at the main worktree's `docs/critic/`.

## Checks

- `scripts/lint.sh` before every commit, then `cargo test`. It runs, in
  order and stopping at the first problem: rustfmt, clippy
  (`-D warnings`), rustdoc (`RUSTDOCFLAGS="-D warnings"`), typos,
  cargo-deny and cargo-shear, then rustfmt and plain clippy on each
  spike.
- Lints live in the workspace `Cargo.toml` (`[workspace.lints]`):
  clippy `all` and `pedantic`, a few borrow and restriction picks, and a
  short allow list, each with its reason. Spikes are throwaway
  prototypes and only get rustfmt, default clippy and typos.
- Silence a lint locally with `#[expect(clippy::..., reason = "...")]`,
  never `#[allow]`, so a stale suppression surfaces. Use it when the fix
  would cost a memory budget or the borrow design.
- Intentional words that typos flags (Python names, ASS tags) go in
  `_typos.toml`.

## Commits

- Run `git config core.hooksPath .githooks` once after cloning:
  `.githooks/commit-msg` enforces the rules below.
- Subject: `<module>: <imperative verb> ...`, where `<module>` is the
  bare Rust module that changed, with no crate prefix (`ass: ignore a
  leading BOM`, `disk_merge: port difflib opcodes`). Several modules
  join with `+` (`undo+disk_sync: share lines`); name the ones whose
  behaviour changed, and more than three means the commit is too big.
- Other work: `spike/<name>:` for spikes, `workspace:` or `lint:` for
  workspace and lint config. Test-only changes take the module under
  test; memory tests `memory_<round>:` or the module.
- The verb is lowercase and imperative (`add`, not `adds`, `added` or
  `adding`). At most 50 characters, no trailing period, then a blank
  line and a body wrapped at 72.
- No Conventional Commits types as the module (`feat`, `fix`, `docs`,
  `test`...), no trailers.
- Commit each module as soon as it works and its checks pass. Never push.
