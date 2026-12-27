# Command gap

bubblesub2's registered commands (`bubblesub2.commands.registry`, aliases
included) that moosub's built-in registry (`cmd::builtin::register`) does
not have. After the media and cmd-gaps rounds every one is ported except
these four glue commands, which the key loop does on purpose:

| done by the key loop | how |
|---|---|
| `move` | a binding's `move <motion> ...` step runs the motion (`keymap::unwrap_move`) |
| `move_visual` | `input.rs` extends the visual selection by the motion |
| `start_operator` | `input.rs` keeps the pending operator |
| `apply_operator` | `input.rs` runs the operator over the motion's span |

They are Python's `input_dispatch` wrappers around motions and operators,
not commands anyone types (see the headers of `input.rs` and
`cmd/grid.rs`). A binding may still name `move`: `keymap::check_target`
accepts it when its argument is a motion.

To redo it, dump `Registry::entries()` after `builtin::register` (names
and aliases) and compare with the instances of
`bubblesub2.commands.registry` once every `bubblesub2.commands` module is
imported.
