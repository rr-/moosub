# The usual tasks; each one runs its script in scripts/, which stay the
# real thing (CI calls them directly). Run `just` to list them.
#
# Builds run under $MOOSUB_RUN when it is set, else under
# .worktrees/fastlane when this checkout has one (a memory-capped scope),
# else as they are.

run := env("MOOSUB_RUN", if path_exists(justfile_directory() / ".worktrees/fastlane") == "true" { justfile_directory() / ".worktrees/fastlane" } else { "" })

# list the tasks
default:
    @just --list --unsorted

# the per-commit check: format, lints, docs, licences
lint:
    {{run}} scripts/lint.sh

# every test, past the first failing one
test *args:
    {{run}} cargo test --no-fail-fast {{args}}

# build and copy the programs to ~/.local/bin
install:
    {{run}} scripts/install.sh

# cross-build the Windows exes
win *args:
    {{run}} nice scripts/build-windows.sh {{args}}

# build the portable Linux programs (needs scripts/linux/media.sh's prefix)
linux *args:
    {{run}} scripts/build-linux.sh {{args}}

# remake the icons from crates/moosub-gui/assets/cow.svg
icon:
    scripts/make-icon.sh
