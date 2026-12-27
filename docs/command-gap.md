# Command gap

bubblesub2's registered commands (`bubblesub2.commands.registry`, aliases
included) that visub's built-in registry (`cmd::builtin::register`) does
not have. Taken on main at 8f4db4c: 256 Python names, 29 missing, plus
the 13 media commands of `grid_commands.py` that main lacked too.

| missing | done by the key loop on purpose | media |
|---|---|---|
| `conflicts` (ex) | `move` | `toggle_pause` |
| `search_word` (grid_motions) | `move_visual` | `play_current_subtitle` |
| `sub_yank` (grid_operators) | `start_operator` | `play_region_around` |
| `sub_paste` (grid) | `apply_operator` | `sub_set_time` |
| `merge_next` (timing_selection) | `unglue_next` | `sub_seek_to_boundary` |
| `delete_line_or_sub` (merged) | `timing_once` | `sub_seek_to_other_boundary` |
| `flow` (merged) | | `seek_relative` |
| `focus_field` (merged) | | `seek_to_keyframe` |
| `join_lines` (merged) | | `seek_to_scene_change` |
| `open_sub` (merged) | | `snap_to_keyframe` |
| `smart_paste` (merged) | | `snap_to_scene_change` |
| `sub_delete_line` (merged) | | `sub_place_at_frame` |
| `sub_paste_text` (merged) | | `align` |
| `sub_yank_line` (merged) | | `sel_play` (timing_selection) |
| `switch_field` (merged) | | `karaoke_play_boundary` (karaoke) |
| `visual_apply` (merged) | | `seek` (timing_ex) |
| | | `volume`, `speed`, `mute`, `unmute` (ex) |

The key loop column is the grid's motions and operators, and the state
`input.rs` settles itself (see the header of `cmd/grid.rs`). The missing
column waits on the clipboard, the field editor's search and the merge
of changes on disk.

To redo it, dump `Registry::entries()` after `builtin::register` (names
and aliases) and compare with the instances of
`bubblesub2.commands.registry` once every `bubblesub2.commands` module is
imported.
