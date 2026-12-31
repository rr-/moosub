# Coming from Aegisub

moosub does what Aegisub does for a typesetter-free subtitle job (timing,
translating, editing text, styles), but it is driven like Vim: keys are
commands until you start typing into a field. This page maps the
Aegisub habits onto moosub. `:tutor` is the hands-on version; `<f1>`
shows the keys of the mode you are in, `<c-x>` finds any command.

## The model

| Aegisub | moosub |
| --- | --- |
| Subtitle grid + edit box | One grid. The current line's text is edited in place in normal mode (`i`, `a`, `x`, `cw` ...); `<esc>` leaves typing. |
| Commit (Enter / Ctrl+Enter) | Nothing to commit: every change lands at once and is one undo step. `o` opens a new text line, `:sub_insert --after` a new subtitle. |
| Audio box | Timing mode (`T`): the spectrogram and the video take the keys. `h`/`l` seek, `;`/`'` go to the line's start/end, `<enter>` starts a line at the playhead. |
| Selecting rows with the mouse | Visual mode (`V`, then `j`/`k`): commands apply to the selected subtitles. |
| Several languages in several files | One `.moo` file holds every language of a line; `]l`/`[l` switch the one you edit, `]r`/`[r` the one shown beside it. |
| Comments in the text (`{...}`) | A note field per line (`<tab>` switches to it). |

## Menus to commands

| Aegisub | moosub |
| --- | --- |
| File > Open / Save / Save As | `:e PATH`, `:w`, `:saveas PATH`; `:oldfiles` for recent files |
| Video > Open Video, Audio > Open Audio | `:video PATH`, `:audio PATH` |
| Edit > Find / Replace | `/pattern` then `n`/`N`; `:s/pattern/replacement/g` |
| Subtitle > Styles Manager | `:styles` |
| File > Properties | `:metadata` |
| Timing > Shift Times | `:shift +300ms` |
| Timing > post-processor (lead-in, keyframe snapping) | `:snap_to_keyframe`, `:snap`, `sub_glue_next` (`gl`) |
| Subtitle > Split / Join lines | `:split_sub`, `:join_lines`, `merge_next` (`gj` in visual mode) |
| Tools > Spell Checker | misspellings are underlined; `]s` goes to the next, `z=` suggests, `zg` adds the word |
| Automation scripts | Lua commands and plugins (`docs/lua-api.md`) |

## Aegisub's chords

moosub doesn't bind Aegisub's chords: its own keys are modal and do more.
If your fingers want them anyway, paste these into the `bindings.txt` in
moosub's config folder, or type each after `:bind` (`:bind any <c-z>
undo`), which saves it there too:

```
any <c-z>  undo
any <c-y>  redo
any <c-f>  enter_mode search
any <f3>   search_next --all
any <s-f3> search_previous --all
any <c-1>  sub_seek_to_boundary --start
any <c-2>  sub_seek_to_boundary --end
any <c-3>  sub_set_time --start
any <c-4>  sub_set_time --end
```

They are undo and redo; search, next and previous match; seek the video
to the line's start and end; set the line's start and end to the video.
None of them takes a key moosub uses. The audio box's letters (S, Q, W,
E, D, Z, X, G) are left out: timing mode uses those keys for its own
commands. `<c-s>` (save) and `<c-q>` (quit) work as they are.
