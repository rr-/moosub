# Recipes

Short paths through the code for the changes made most often. Each one
lists the files to touch, in order, and the check that proves it works.
The module docs say why things are shaped this way; this page only says
where.

## Add a command

Commands are Lua, also most of the editor's own ones (`commands/`). Motions,
operators, clipboard commands, popup and per-keystroke commands, and the
ones that are themselves a primitive (media backend, lifecycle) stay Rust,
in `crates/moosub-core/src/cmd/`; `moosub run --no-plugins --commands --`
lists the registry.

1. Write `commands/<name>.lua`. `crates/moosub-lua/build.rs` bundles
   every file in `commands/`, so there is no list to update:

   ```lua
   -- :toggle_comment: turns the selected lines into comments, and back.
   moosub.command {
     name = "toggle_comment",
     description = "toggle the comment state of the selected subtitles",
     range = true,
     args = {},
     run = function(cx)
       for _, i in ipairs(cx:selection()) do
         cx:edit(i, { comment = not cx:line(i).comment })
       end
     end,
   }
   ```

   `docs/lua-api.md` lists everything `cx` offers. If the command needs
   something only Rust can do, add a primitive first (see
   [Add a Lua binding](#add-a-lua-binding)).
2. Test it in `crates/moosub-lua/tests/commands.rs`. `setup(&[lines])`
   gives a core, the registry and the plugins, and
   `run(&mut core, &registry, "name args")` runs the command.
3. To give it a key, add a line to `crates/moosub-core/src/bindings.txt`
   (`mode key command args`, for example `any <f11> toggle_fullscreen`).
   Keys are spelled as `crates/moosub-gui/src/keys.rs` writes them.
   Add the key there too if it's missing.
   Then regenerate the key reference, `docs/BINDINGS.md`:
   `MOOSUB_BLESS=1 cargo test -p moosub-lua --test bindings_doc`.

## Add a Lua binding

A binding is a `cx:` method, called a primitive, that a command calls.

1. Declare it in the doc macro in `crates/moosub-lua/src/plugins.rs`,
   next to the others: its doc comment, `fn "name"(args) -> returns`,
   then `scope Plugin since 6;`. The scope says who may call it
   (`Plugin`: commands and plugins). `since` is `SCRIPT_API_VERSION`.
2. Implement it in the same file with
   `methods.add_method_mut("name", |_, this, args| { ... })`.
   `this.cx` is the editor.
3. If a frontend has to act on it (the window, the player), set a
   request flag on `Editor` (`crates/moosub-core/src/editor.rs`, for
   example `fullscreen_toggle_requested`). The GUI takes the flag with
   `std::mem::take` in `App::logic` (`crates/moosub-gui/src/app.rs`).
   The headless frontend just leaves it set.
4. Regenerate the API docs:
   `MOOSUB_BLESS=1 cargo test -q -p moosub-lua --test api_docs` rewrites
   `docs/lua-api.md` and `docs/lua/plugin/moosub.lua`. Without the
   variable, the test fails whenever they are stale.

## Add a setting

1. Add a field to a `settings_group!` in
   `crates/moosub-settings/src/settings.rs`. Give it a doc comment, a
   type, a default and, if needed, a `Meta` (`Meta::min(0.0)`, or
   `.restart()` when it only takes effect at the next start):

   ```rust
   /// Changes each document can undo, as vim's `undolevels`.
   undolevels: i64 = 1000, Meta::min(1.0);
   ```

   Its name is the field name, with the group's prefix (`ui.`) in front.
   `:set`, completion, `settings.txt` and the Lua API all pick it up
   from there.
2. Read it as a field: `core.editor.settings.undolevels`. Write it
   through `settings.edit(|s| s.ui.window_size = ...)`, so the change
   event fires.
3. If something must react when it changes, and reading it where it is
   used isn't enough: add a `SettingId` variant with its name in
   `SettingId::NAMED` (same file). Then handle it in the settings
   subscriber in `Session::wire` (`crates/moosub-core/src/session.rs`),
   next to `SettingId::Undolevels`. Panes are told already: every change
   notifies `Topic::SETTINGS`.

## Add a palette colour

Every colour a pane paints is a palette entry. Don't derive colours at
paint time with alpha, `lighter` or `darker`.

1. Add a `palette.ui.<name> = #rrggbb` line (or `#rrggbbaa`) to
   `themes/dark.txt`, with a `#` comment above it saying what it
   colours. Add the same name, in the same position, to
   `themes/light.txt`. The build stops if the two files disagree.
2. Build. `crates/moosub-gui/build.rs` generates a `colors.<name>`
   field on `ThemedColors`, using the comment as its doc. The setting
   `palette.ui.<name>` comes from the same line, so `:theme` and `:set`
   change it.
3. Paint with `cx.colors.<name>`. Use the app's one shared
   `ThemedColors`; never build one of your own.

`palette.term.*` lines work the same way for the terminal palette, with
xterm-256 indices as values.

## Add a pane

1. Read `crates/moosub-gui/PANES.md`. It covers the pane API, the loop
   turn and who owns what.
2. Write a module under `crates/moosub-gui/src/` with a struct that
   implements `pane::Pane`:
   - `new(setup)` builds it once, subscribing to buses there if needed;
   - `topics()` says what it shows;
   - `refresh(topics, core)` rebuilds its view when those topics change;
   - `ui(ui, cx)` paints from what `refresh` kept, and runs commands
     with `cx.run(":name")`.

   A popup also implements `pane::Popup`.
3. Give it a place in `Window` (`crates/moosub-gui/src/window.rs`):
   build it in `Window::new`, lay it out in `Window::ui` (a `Splitter`
   from `layout.rs` if it shares room with another pane), and draw it
   with `bordered(...)` or `child(...)`.
4. Keep its layout maths in `layout.rs` as pure functions on `Rect`s,
   so it can be tested without a window.

## Retake the README screenshot

Retake it when the look changes, from the installed editor
(`scripts/install.sh` first):

```sh
scripts/screenshot.sh path/to/mako/01.moo 63
```

It opens the file on its own Xvfb display with a copy of your config,
so the theme and palette are yours and nothing is written back, puts
the cursor on line 63 in a 1440x820 window, waits for the spectrogram
and the video band to fill in (a minute or two), and writes
`docs/assets/screenshot.png`. The episode is Mahou no Mako-chan #01,
which isn't in this repository; any `.moo` with its media works. It
needs Xvfb, xdotool and ImageMagick.

## Before committing

Run `scripts/lint.sh` (it must print `== ok`), `cargo test`, then
`python3 scripts/hack.py --check` if you changed a dependency or its
features.
