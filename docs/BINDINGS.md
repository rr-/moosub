# Key bindings

The keys moosub ships with, by mode. This page is generated from `crates/moosub-core/src/bindings.txt`: don't edit it, edit that file and run `MOOSUB_BLESS=1 cargo test -p moosub-lua --test bindings_doc`.

In the editor, `<f1>` shows the keys of the mode you are in, `<c-x>` finds a command by name, key or description, and `:bindings` lists every binding, your own included. `:bind` and `:unbind` change them; docs/AEGISUB.md has Aegisub's chords to paste.

## any

Every mode, where the mode doesn't bind the key itself (text insert and the command line only take the alt keys and the ones written as such).

| Keys | Runs | Does |
| --- | --- | --- |
| `<esc>` | `enter_mode normal` | switch to the given editor mode |
| `<c-q>` | `q` | close the active document, refusing if it has unsaved changes |
| `<c-s>` | `w` | save the active document; to another file, only a copy (see :saveas) |
| `<f11>` | `toggle_fullscreen` | switch the window in or out of fullscreen |
| `<a-enter>` | `toggle_fullscreen` | switch the window in or out of fullscreen |
| `<c-->` | `zoom_ui -1` | make everything in the window bigger (or smaller, when negative) by tenths: -1 |
| `<c-=>` | `zoom_ui 1` | make everything in the window bigger (or smaller, when negative) by tenths: 1 |
| `<c-+>` | `zoom_ui 1` | make everything in the window bigger (or smaller, when negative) by tenths: 1 |
| `<c-0>` | `reset_ui_zoom` | put the window's zoom back to the default |
| `<c-w>+` | `resize_pane media 1` | grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink: media 1 |
| `<c-w>=` | `resize_pane media 1` | grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink: media 1 |
| `<c-w>-` | `resize_pane media -1` | grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink: media -1 |
| `<c-w><gt>` | `resize_pane video 1` | grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink: video 1 |
| `<c-w><lt>` | `resize_pane video -1` | grow the video and spectrogram over the grid (media) or the video over the spectrogram (video); negative to shrink: video -1 |
| `<c-t>` | `timing_once` | run one timing-mode key, then go back to the mode before |
| `<c-x>` | `palette` | find a command by its name, keys or description and put it on the command line |
| `<f1>` | `cheat_sheet` | list the keys that work in a mode (the current one by default), grouped by command, with descriptions |
| `<a-r>` | `play_current_subtitle` | play the video over the current subtitle's time range |
| `<a-p>` | `toggle_pause` | toggle video playback pause |
| `<a-w>` | `toggle_pause` | toggle video playback pause |
| `<a-[>` | `sub_set_time --start` | set the selected subtitles' start or end time to the current pts: start |
| `<a-]>` | `sub_set_time --end --chain` | set the selected subtitles' start or end time to the current pts: end chain |
| `<a-,>` | `seek_relative -1 --frames` | seek the video by a relative amount of frames or time: -1 frames |
| `<a-.>` | `seek_relative 1 --frames` | seek the video by a relative amount of frames or time: 1 frames |
| `<a-h>` | `seek_relative -1 --seconds` | seek the video by a relative amount of frames or time: -1 seconds |
| `<a-l>` | `seek_relative 1 --seconds` | seek the video by a relative amount of frames or time: 1 seconds |
| `<a-s-h>` | `seek_relative -5 --seconds` | seek the video by a relative amount of frames or time: -5 seconds |
| `<a-s-l>` | `seek_relative 5 --seconds` | seek the video by a relative amount of frames or time: 5 seconds |
| `<a-1>` | `play_region_around --start --before` | play a short region around the current subtitle's boundary: start before |
| `<a-2>` | `play_region_around --start --after` | play a short region around the current subtitle's boundary: start after |
| `<a-3>` | `play_region_around --end --before` | play a short region around the current subtitle's boundary: end before |
| `<a-4>` | `play_region_around --end --after` | play a short region around the current subtitle's boundary: end after |

## text_normal

Normal mode, the one the editor starts in: the current line's text is edited in place, vim's normal-mode keys move and change it, and the grid's keys move between lines. A subtitle is vim's line and its rows (`\N`) are the screen lines: `j`, `k`, `dd`, `p`, `0`, `$`, `A` and `o` take whole subtitles, `gj`, `gk`, `g0` and `g$` go by row. To make `j` and `k` go by row, add `text_normal j row_down` and `text_normal k row_up` to your `bindings.txt`.

| Keys | Runs | Does |
| --- | --- | --- |
| `ZZ` | `xit` | save the active document if it has unsaved changes, then close it |
| `ZQ` | `q!` | close the active document, discarding unsaved changes |
| `<esc>` | `exit_to_grid` | commit the field edit and return to the subtitle grid |
| `<c-c>` | `abort_edit` | discard the field edit and return to the subtitle grid |
| `:` | `enter_mode command_line` | switch to the given editor mode: command_line |
| `u` | `undo` | undo the last change (count times) |
| `<c-r>` | `redo` | redo the last undone change (count times) |
| `.` | `repeat_change` | repeat the last change (a count replaces the one it was typed with) |
| `<c-.>` | `repeat_change` | repeat the last change (a count replaces the one it was typed with) |
| `m` | `await_char mark` | run a command with the next key typed as its argument: mark |
| `` ` `` | `await_char goto_mark` | run a command with the next key typed as its argument: goto_mark |
| `'` | `await_char goto_mark_line` | run a command with the next key typed as its argument: goto_mark_line |
| `q` | `record_macro` | record keys into a register (upper case appends), or stop recording |
| `@` | `await_char play_macro` | run a command with the next key typed as its argument: play_macro |
| `<c-o>` | `jump_older` | go back to the line an earlier jump left (count times) |
| `<c-i>` | `jump_newer` | go forward again through the lines jumps left (count times) |
| `g;` | `change_older` | go back to where an earlier change was (count times; vim's g;) |
| `g,` | `change_newer` | go forward again through where the changes were (count times; vim's g,) |
| `c` | `field_change` | delete the text covered by a motion and enter insert mode |
| `d` | `field_delete` | delete the text covered by a motion |
| `y` | `field_yank` | yank the text covered by a motion to the clipboard |
| `gu` | `field_lowercase` | lowercase the text covered by a motion |
| `gU` | `field_uppercase` | uppercase the text covered by a motion |
| `g~` | `field_swap_case` | swap the case of the text covered by a motion |
| `guu` | `field_case_line lower` | change the case of the current line (and count-1 below it): lower |
| `gugu` | `field_case_line lower` | change the case of the current line (and count-1 below it): lower |
| `gUU` | `field_case_line upper` | change the case of the current line (and count-1 below it): upper |
| `gUgU` | `field_case_line upper` | change the case of the current line (and count-1 below it): upper |
| `g~~` | `field_case_line swap` | change the case of the current line (and count-1 below it): swap |
| `gq` | `field_format` | break the rows of the subtitles a motion covers again to fit, the cursor going to the last |
| `gqq` | `field_format_line` | break the rows of the current subtitle (and count-1 below it) again to fit |
| `gqgq` | `field_format_line` | break the rows of the current subtitle (and count-1 below it) again to fit |
| `gw` | `field_format_keep` | break the rows of the subtitles a motion covers again to fit, the cursor staying put |
| `gww` | `field_format_line --keep` | break the rows of the current subtitle (and count-1 below it) again to fit: keep |
| `gwgw` | `field_format_line --keep` | break the rows of the current subtitle (and count-1 below it) again to fit: keep |
| `g~g~` | `field_case_line swap` | change the case of the current line (and count-1 below it): swap |
| `cc` | `sub_change_line` | empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc) |
| `C` | `change_to_end` | delete from the cursor to the end of the field (the subtitle's last row) and enter insert mode |
| `D` | `delete_to_end` | delete from the cursor to the end of the field (the subtitle's last row) |
| `x` | `delete_character` | delete the character under the cursor |
| `X` | `delete_previous_character` | delete the character before the cursor and commit |
| `r` | `start_replace_character` | await a character to replace the one under the cursor |
| `s` | `substitute_character` | delete the character under the cursor and enter insert mode |
| `S` | `sub_change_line` | empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc) |
| `~` | `toggle_case` | toggle the case of the character under the cursor |
| `i` | `enter_insert --before` | enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R): before |
| `a` | `enter_insert --after` | enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R): after |
| `I` | `enter_insert --field-start` | enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R): field-start |
| `A` | `enter_insert --field-end` | enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R): field-end |
| `<c-j>` | `sub_move --below` | reorder the selected subtitles up or down the list: below |
| `<c-k>` | `sub_move --above` | reorder the selected subtitles up or down the list: above |
| `h` | `char -1` | move the cursor left or right by a character: -1 |
| `l` | `char 1` | move the cursor left or right by a character: 1 |
| `0` | `field_home` | move the cursor to the start of the field (the subtitle's first row) |
| `$` | `field_end` | move the cursor to the end of the field (the subtitle's last row), or with a count to the end of the row that many rows down less one |
| `^` | `field_first_non_blank` | move the cursor to the first non-blank character of the field (on the subtitle's first row) |
| `g0` | `home` | move the cursor to the start of the row |
| `g$` | `end` | move the cursor to the end of the row |
| `g^` | `first_non_blank` | move the cursor to the first non-blank character of the row |
| `g_` | `field_last_non_blank` | move the cursor to the last non-blank character of the field (on the subtitle's last row) |
| `<home>` | `field_home` | move the cursor to the start of the field (the subtitle's first row) |
| `<end>` | `field_end` | move the cursor to the end of the field (the subtitle's last row), or with a count to the end of the row that many rows down less one |
| `b` | `word -1` | move the cursor to the previous or next word: -1 |
| `B` | `big_word -1` | move the cursor to the previous or next WORD: -1 |
| `ge` | `word_end -1` | move the cursor to the end of the previous or next word: -1 |
| `gE` | `big_word_end -1` | move the cursor to the end of the previous or next WORD: -1 |
| `w` | `word 1` | move the cursor to the previous or next word: 1 |
| `(` | `sentence -1` | move the cursor to the start of the previous or next sentence: -1 |
| `)` | `sentence 1` | move the cursor to the start of the previous or next sentence: 1 |
| `W` | `big_word 1` | move the cursor to the previous or next WORD: 1 |
| `e` | `word_end 1` | move the cursor to the end of the previous or next word: 1 |
| `E` | `big_word_end 1` | move the cursor to the end of the previous or next WORD: 1 |
| `f` | `find 1` | move the cursor to the next occurrence of a character on the line: 1 |
| `F` | `find -1` | move the cursor to the next occurrence of a character on the line: -1 |
| `t` | `till 1` | move the cursor just before the next occurrence of a character |
| `;` | `repeat_find` | repeat the last find/till motion |
| `,` | `repeat_find_opposite` | repeat the last find/till motion in the opposite direction |
| `%` | `matching_delimiter` | move the cursor to the matching bracket/quote |
| `iw` | `inner_word` | select the word under the cursor |
| `aw` | `around_word` | select the word under the cursor and its trailing whitespace |
| `iW` | `inner_big_word` | select the WORD under the cursor |
| `aW` | `around_big_word` | select the WORD under the cursor and its trailing whitespace |
| `ib` | `inner_delimited ( )` | select the contents of the enclosing delimiter pair: ( ) |
| `i(` | `inner_delimited ( )` | select the contents of the enclosing delimiter pair: ( ) |
| `i)` | `inner_delimited ( )` | select the contents of the enclosing delimiter pair: ( ) |
| `ab` | `around_delimited ( )` | select the enclosing delimiter pair and their contents: ( ) |
| `a(` | `around_delimited ( )` | select the enclosing delimiter pair and their contents: ( ) |
| `a)` | `around_delimited ( )` | select the enclosing delimiter pair and their contents: ( ) |
| `i[` | `inner_delimited [ ]` | select the contents of the enclosing delimiter pair: [ ] |
| `i]` | `inner_delimited [ ]` | select the contents of the enclosing delimiter pair: [ ] |
| `a[` | `around_delimited [ ]` | select the enclosing delimiter pair and their contents: [ ] |
| `a]` | `around_delimited [ ]` | select the enclosing delimiter pair and their contents: [ ] |
| `iB` | `inner_delimited { }` | select the contents of the enclosing delimiter pair: { } |
| `i{` | `inner_delimited { }` | select the contents of the enclosing delimiter pair: { } |
| `i}` | `inner_delimited { }` | select the contents of the enclosing delimiter pair: { } |
| `aB` | `around_delimited { }` | select the enclosing delimiter pair and their contents: { } |
| `a{` | `around_delimited { }` | select the enclosing delimiter pair and their contents: { } |
| `a}` | `around_delimited { }` | select the enclosing delimiter pair and their contents: { } |
| `i<lt>` | `inner_delimited < >` | select the contents of the enclosing delimiter pair: < > |
| `i<gt>` | `inner_delimited < >` | select the contents of the enclosing delimiter pair: < > |
| `a<lt>` | `around_delimited < >` | select the enclosing delimiter pair and their contents: < > |
| `a<gt>` | `around_delimited < >` | select the enclosing delimiter pair and their contents: < > |
| `i„` | `inner_delimited „“ ”` | select the contents of the enclosing delimiter pair: „“ ” |
| `i“` | `inner_delimited „“ ”` | select the contents of the enclosing delimiter pair: „“ ” |
| `i”` | `inner_delimited „“ ”` | select the contents of the enclosing delimiter pair: „“ ” |
| `a„` | `around_delimited „“ ”` | select the enclosing delimiter pair and their contents: „“ ” |
| `a“` | `around_delimited „“ ”` | select the enclosing delimiter pair and their contents: „“ ” |
| `a”` | `around_delimited „“ ”` | select the enclosing delimiter pair and their contents: „“ ” |
| `i«` | `inner_delimited « »` | select the contents of the enclosing delimiter pair: « » |
| `i»` | `inner_delimited « »` | select the contents of the enclosing delimiter pair: « » |
| `a«` | `around_delimited « »` | select the enclosing delimiter pair and their contents: « » |
| `a»` | `around_delimited « »` | select the enclosing delimiter pair and their contents: « » |
| `i"` | `inner_quote "` | select the contents of the enclosing quote pair: " |
| `a"` | `around_quote "` | select the enclosing quote pair and their contents: " |
| `i'` | `inner_quote '` | select the contents of the enclosing quote pair: ' |
| `a'` | `around_quote '` | select the enclosing quote pair and their contents: ' |
| `` i` `` | `` inner_quote ` `` | select the contents of the enclosing quote pair: ` |
| `` a` `` | `` around_quote ` `` | select the enclosing quote pair and their contents: ` |
| `is` | `inner_sentence` | select the sentence under the cursor |
| `as` | `around_sentence` | select the sentence under the cursor and the blanks after it |
| `ip` | `inner_paragraph` | select the rows of the paragraph under the cursor |
| `ap` | `around_paragraph` | select the paragraph under the cursor and the blank rows after it |
| `it` | `inner_tag` | select the contents of the enclosing tag block |
| `at` | `around_tag` | select the enclosing tag block with its tags |
| `gn` | `search_match` | select the search match under or after the cursor |
| `gN` | `search_match_back` | select the search match under or before the cursor |
| `v` | `enter_field_visual` | enter visual mode, anchoring the selection at the cursor |
| `<c-v>` | `visual_block` | block visual mode (vim's <c-v>): select columns over the rows of the field; d, y, c, I and A work on every row of it |
| `gv` | `reselect_visual` | select the last visual selection again (vim's gv): from text normal mode the field's or the lines', whichever was left last; the lines' from timing mode |
| `zg` | `spell_add_word` | always accept the word under the cursor in this project |
| `zG` | `spell_add_word_global` | always accept the word under the cursor, in every project |
| `zw` | `spell_mark_wrong` | always flag the word under the cursor in this project |
| `zW` | `spell_mark_wrong_global` | always flag the word under the cursor, in every project |
| `zu` | `spell_remove_word` | forget the word under the cursor in this project's lists |
| `zU` | `spell_remove_word_global` | forget the word under the cursor in the global lists |
| `z=` | `spell_suggest` | list spelling suggestions for the word under the cursor to replace it with |
| `zi` | `spell_ignore_word` | accept the word under the cursor until moosub quits |
| `]s` | `spell_next_misspelled` | move the cursor to the next misspelled word, on to the next lines |
| `[s` | `spell_previous_misspelled` | move the cursor to the previous misspelled word, back to earlier lines |
| `]p` | `problem_next_in_text` | move the cursor to the next problem, on to the next lines |
| `[p` | `problem_previous_in_text` | move the cursor to the previous problem, back to earlier lines |
| `gf` | `fix` | apply the problem checkers' safe fixes to the current line or selection (:%fix for all) |
| `j` | `line_down` | move down a subtitle, keeping the column; under an operator, whole subtitles (vim's j) |
| `k` | `line_up` | move up a subtitle, keeping the column; under an operator, whole subtitles (vim's k) |
| `J` | `join_lines` | join the next text line onto this one; on a subtitle's last line, merge the next subtitle into this one; --no-space joins as they are (vim's gJ) |
| `gj` | `row_down` | move down a text row, on into the next subtitle at the last row of the current one (vim's gj) |
| `gk` | `row_up` | move up a text row, on into the previous subtitle at the first row of the current one (vim's gk) |
| `dd` | `sub_delete_line` | delete the current subtitle (and count-1 below it) |
| `yy` | `sub_yank_line` | yank the current subtitle (and count-1 below it) |
| `Y` | `yank_to_end` | yank from the cursor to the end of the field (the subtitle's last row), charwise |
| `p` | `smart_paste --after` | put whole subtitles after or before the current one (a linewise register), or text into the field at the cursor (a charwise one): after |
| `P` | `smart_paste --before` | put whole subtitles after or before the current one (a linewise register), or text into the field at the cursor (a charwise one): before |
| `gp` | `smart_paste --after --follow` | put whole subtitles after or before the current one (a linewise register), or text into the field at the cursor (a charwise one): after follow |
| `gP` | `smart_paste --before --follow` | put whole subtitles after or before the current one (a linewise register), or text into the field at the cursor (a charwise one): before follow |
| `R` | `enter_insert --replace` | enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R): replace |
| `o` | `open_sub --after` | insert a blank subtitle below or above and start typing it: after |
| `O` | `open_sub --before` | insert a blank subtitle below or above and start typing it: before |
| `V` | `enter_mode visual` | switch to the given editor mode: visual |
| `<space>` | `toggle_pause` | toggle video playback pause |
| `T` | `enter_mode timing` | switch to the given editor mode: timing |
| `<tab>` | `switch_field` | move the editing cursor between a subtitle's text and note, or on through every language shown (`:ref all`); from another field (`focus_field`), back to the text |
| `<s-tab>` | `switch_field --back` | move the editing cursor between a subtitle's text and note, or on through every language shown (`:ref all`); from another field (`focus_field`), back to the text: back |
| `<c-l>` | `unselect \| nohighlight` | clear the subtitle selection; hide the search highlight until the next search |
| `<enter>` | `goto_counted_subtitle` | move to the subtitle line at the given count |
| `gg` | `goto_first` | move to the first subtitle line, or the line at the given count |
| `G` | `goto_absolute` | move to the subtitle line at the given count, or the last line |
| `z<enter>` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `z-` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `M` | `viewport_middle` | move to the middle of the visible viewport |
| `<c-g>` | `fileinfo` | show the file's name, whether it is modified and the line you are on |
| `zt` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `zb` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `z.` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `zz` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `<c-d>` | `half_page_down` | scroll down by half a viewport |
| `<c-u>` | `half_page_up` | scroll up by half a viewport |
| `<pagedown>` | `page_down` | scroll down by a full viewport |
| `<pageup>` | `page_up` | scroll up by a full viewport |
| `<c-f>` | `page_down` | scroll down by a full viewport |
| `<c-b>` | `page_up` | scroll up by a full viewport |
| `gJ` | `join_lines --no-space` | join the next text line onto this one; on a subtitle's last line, merge the next subtitle into this one; --no-space joins as they are (vim's gJ): no-space |
| `ga` | `cycle_actor` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first |
| `gA` | `cycle_actor --reverse` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first: reverse |
| `gs` | `cycle_style` | cycle the style field through the styles in use and defined, most recently used (above this line) first |
| `gS` | `cycle_style --reverse` | cycle the style field through the styles in use and defined, most recently used (above this line) first: reverse |
| `z0` | `reset_waveform_zoom` | reset the waveform view's zoom and scroll to the defaults |
| `gh` | `sub_glue_prev` | extend the current subtitle's start to meet the previous one |
| `gl` | `sub_glue_next` | extend the current subtitle's end to meet the next one |
| `<c-enter>` | `sub_insert --after` | insert a new blank subtitle before or after the selection: after |
| `<c-s-enter>` | `sub_insert --before` | insert a new blank subtitle before or after the selection: before |
| `g[` | `adjust_volume -5` | adjust the playback volume by a relative amount: -5 |
| `g]` | `adjust_volume 5` | adjust the playback volume by a relative amount: 5 |
| `g(` | `adjust_playback_speed -0.1` | adjust the playback speed by a relative amount: -0.1 |
| `g)` | `adjust_playback_speed 0.1` | adjust the playback speed by a relative amount: 0.1 |
| `gm` | `toggle_mute` | toggle whether playback audio is muted |
| `gc` | `toggle_comment` | toggle the comment state of the selected subtitles |
| `/` | `enter_mode search` | switch to the given editor mode: search |
| `?` | `enter_mode search_backward` | switch to the given editor mode: search_backward |
| `*` | `search_word` | search for the word under the text cursor, as vim's * and # |
| `#` | `search_word --backward` | search for the word under the text cursor, as vim's * and #: backward |
| `g*` | `search_word --anywhere` | search for the word under the text cursor, as vim's * and #: anywhere |
| `g#` | `search_word --anywhere --backward` | search for the word under the text cursor, as vim's * and #: anywhere backward |
| `&` | `repeat_substitute` | repeat the last :s with its flags, on this line or (--all) on every line |
| `g&` | `repeat_substitute --all` | repeat the last :s with its flags, on this line or (--all) on every line: all |
| `n` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `N` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `-a` | `focus_field actor` | edit another field of the subtitles in normal mode (it sticks across subtitles); <tab> goes back to the text: actor |
| `-A` | `start_field_edit actor --clear` | begin editing a subtitle field: actor clear |
| `-s` | `focus_field style` | edit another field of the subtitles in normal mode (it sticks across subtitles); <tab> goes back to the text: style |
| `-S` | `start_field_edit style --clear` | begin editing a subtitle field: style clear |
| `]k` | `seek_to_keyframe --next` | seek the video to a nearby keyframe: next |
| `[k` | `seek_to_keyframe --prev` | seek the video to a nearby keyframe: prev |
| `]c` | `seek_to_scene_change --next` | seek the video to a nearby scene change (found in the video band): next |
| `[c` | `seek_to_scene_change --prev` | seek the video to a nearby scene change (found in the video band): prev |
| `]g` | `goto_silence 1` | move to the next or previous gap between subtitle lines: 1 |
| `[g` | `goto_silence -1` | move to the next or previous gap between subtitle lines: -1 |
| `]l` | `language --next` | show the languages (-l), edit another one (a new code adds it; the video and CPS follow; --next and --prev cycle through them), or remove one without text (-d CODE), or put them in another order (--order ja,en: those first, the rest after): next |
| `[l` | `language --prev` | show the languages (-l), edit another one (a new code adds it; the video and CPS follow; --next and --prev cycle through them), or remove one without text (-d CODE), or put them in another order (--order ja,en: those first, the rest after): prev |
| `]r` | `ref --next` | show another language or the notes in the side column (--next and --prev cycle through them); or all the languages (all), or those listed (en,pl,ja), side by side: next |
| `[r` | `ref --prev` | show another language or the notes in the side column (--next and --prev cycle through them); or all the languages (all), or those listed (en,pl,ja), side by side: prev |
| `}` | `goto_silence 1` | move to the next or previous gap between subtitle lines: 1 |
| `{` | `goto_silence -1` | move to the next or previous gap between subtitle lines: -1 |
| `<lt>` | `seek_relative -0.5 --seconds` | seek the video by a relative amount of frames or time: -0.5 seconds |
| `<gt>` | `seek_relative 0.5 --seconds` | seek the video by a relative amount of frames or time: 0.5 seconds |
| `<c-->` | `zoom_waveform 1 --seconds` | zoom the waveform view by a relative time span: 1 seconds |
| `<c-=>` | `zoom_waveform -1 --seconds` | zoom the waveform view by a relative time span: -1 seconds |
| `<c-+>` | `zoom_waveform -1 --seconds` | zoom the waveform view by a relative time span: -1 seconds |
| `<c-0>` | `reset_waveform_zoom` | reset the waveform view's zoom and scroll to the defaults |
| `H` | `seek_relative -5 --seconds` | seek the video by a relative amount of frames or time: -5 seconds |
| `L` | `seek_relative 5 --seconds` | seek the video by a relative amount of frames or time: 5 seconds |
| `<bar>` | `split_sub` | split the subtitle at the playhead or a given time (--pts 2s, 1:02.5, 400ms) |
| `\` | `unglue_next` | move boundaries without autoglue in the next command |
| `<c-p>` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-n>` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |

## text_insert

Typing into a field (`i`, `a`, `o` ...). Printable keys are typed, and `<enter>` breaks the row (a `\N` in the file): neither is a binding, so neither is in the table.

| Keys | Runs | Does |
| --- | --- | --- |
| `<esc>` | `exit_to_text_normal` | exit insert mode back to text-normal mode |
| `<c-c>` | `abort_edit` | discard the field edit and return to the subtitle grid |
| `<backspace>` | `delete_backward` | delete the character before the cursor |
| `<c-h>` | `delete_backward` | delete the character before the cursor |
| `<delete>` | `delete_forward` | delete the character after the cursor |
| `<c-d>` | `delete_forward` | delete the character after the cursor |
| `<c-w>` | `delete_previous_word` | delete the word before the cursor |
| `<c-u>` | `delete_to_start` | delete from the cursor to the start of the line |
| `<c-r>` | `await_char insert_register` | run a command with the next key typed as its argument |
| `<c-s>` | `exit_to_text_normal \| w` | exit insert mode back to text-normal mode; save the active document; to another file, only a copy (see :saveas) |
| `<c-q>` | `exit_to_text_normal \| q` | exit insert mode back to text-normal mode; close the active document, refusing if it has unsaved changes |
| `<c-j>` | `exit_to_grid \| move relative 1 \| start_field_edit text --normal` | commit the field, go to the next subtitle and edit its text in normal mode |
| `<c-k>` | `exit_to_grid \| move relative -1 \| start_field_edit text --normal` | commit the field, go to the previous subtitle and edit its text in normal mode |
| `<left>` | `char -1` | move the cursor left or right by a character: -1 |
| `<c-b>` | `char -1` | move the cursor left or right by a character: -1 |
| `<right>` | `char 1` | move the cursor left or right by a character: 1 |
| `<c-f>` | `char 1` | move the cursor left or right by a character: 1 |
| `<up>` | `up` | move the cursor up a line |
| `<down>` | `down` | move the cursor down a line |
| `<home>` | `home` | move the cursor to the start of the row |
| `<c-a>` | `home` | move the cursor to the start of the row |
| `<end>` | `end` | move the cursor to the end of the row |
| `<c-e>` | `end` | move the cursor to the end of the row |
| `<a-b>` | `word -1` | move the cursor to the previous or next word: -1 |
| `<a-f>` | `word 1` | move the cursor to the previous or next word: 1 |
| `<tab>` | `switch_field` | move the editing cursor between a subtitle's text and note, or on through every language shown (`:ref all`); from another field (`focus_field`), back to the text |
| `<s-tab>` | `switch_field --back` | move the editing cursor between a subtitle's text and note, or on through every language shown (`:ref all`); from another field (`focus_field`), back to the text: back |

## text_visual

A selection inside a field (`v`).

| Keys | Runs | Does |
| --- | --- | --- |
| `<esc>` | `exit_field_visual` | leave visual mode without changing the buffer |
| `v` | `field_visual_char` | turn a block selection charwise, or leave visual mode (vim's v in visual mode) |
| `<c-v>` | `visual_block` | block visual mode (vim's <c-v>): select columns over the rows of the field; d, y, c, I and A work on every row of it |
| `O` | `field_visual_other_corner` | in a block, go to the other corner on the same row (vim's O); else as o |
| `d` | `field_visual_delete` | delete the visual selection |
| `x` | `field_visual_delete` | delete the visual selection |
| `y` | `field_visual_yank` | yank the visual selection to the clipboard |
| `p` | `field_visual_paste` | replace the visual selection with the clipboard; the replaced text goes to the unnamed register (vim's p, the visual_paste_swaps setting) |
| `P` | `field_visual_paste_keep` | replace the visual selection with the clipboard, keeping the register (vim's P) |
| `c` | `field_visual_change` | delete the visual selection and enter insert mode |
| `s` | `field_visual_change` | delete the visual selection and enter insert mode |
| `~` | `field_visual_toggle_case` | toggle the case of the visual selection |
| `u` | `field_visual_case lower` | change the case of the visual selection (lower, upper or swap): lower |
| `U` | `field_visual_case upper` | change the case of the visual selection (lower, upper or swap): upper |
| `gu` | `field_visual_case lower` | change the case of the visual selection (lower, upper or swap): lower |
| `gU` | `field_visual_case upper` | change the case of the visual selection (lower, upper or swap): upper |
| `g~` | `field_visual_case swap` | change the case of the visual selection (lower, upper or swap): swap |
| `o` | `swap_visual_ends` | swap the active end of the visual selection |
| `j` | `row_down` | move down a text row, on into the next subtitle at the last row of the current one (vim's gj) |
| `k` | `row_up` | move up a text row, on into the previous subtitle at the first row of the current one (vim's gk) |
| `r` | `start_visual_replace` | await a character to replace the visual selection with |
| `D` | `exit_field_visual \| sub_delete_line` | leave visual mode without changing the buffer; delete the current subtitle (and count-1 below it) |
| `X` | `exit_field_visual \| sub_delete_line` | leave visual mode without changing the buffer; delete the current subtitle (and count-1 below it) |
| `Y` | `exit_field_visual \| sub_yank_line` | leave visual mode without changing the buffer; yank the current subtitle (and count-1 below it) |
| `C` | `exit_field_visual \| sub_change_line` | leave visual mode without changing the buffer; empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc) |
| `S` | `exit_field_visual \| sub_change_line` | leave visual mode without changing the buffer; empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc) |
| `R` | `exit_field_visual \| sub_change_line` | leave visual mode without changing the buffer; empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc) |
| `I` | `field_visual_insert` | type at the block's left on every row it spans; else at the field's start (vim's I) |
| `A` | `field_visual_append` | enter insert mode after the visual selection (vim's A in visual mode) |

## text_operator

After an operator inside a field (`d`, `c`, `y`), before its motion.

| Keys | Runs | Does |
| --- | --- | --- |
| `T` | `till -1` | move the cursor just before the next occurrence of a character |
| `gg` | `first_row` | the subtitles up to the first (or count-th), for an operator |
| `G` | `last_row` | the subtitles down to the last (or count-th), for an operator |

## timing

Timing mode (`T`): the spectrogram and the video take the keys.

| Keys | Runs | Does |
| --- | --- | --- |
| `ZZ` | `xit` | save the active document if it has unsaved changes, then close it |
| `ZQ` | `q!` | close the active document, discarding unsaved changes |
| `:` | `enter_mode command_line` | switch to the given editor mode: command_line |
| `G` | `goto_absolute` | move to the subtitle line at the given count, or the last line |
| `d` | `sub_delete` | delete the subtitle lines covered by a motion or selection |
| `I` | `sub_insert --before --timed` | insert a new blank subtitle before or after the selection: before timed |
| `A` | `sub_insert --after --timed` | insert a new blank subtitle before or after the selection: after timed |
| `<enter>` | `new_sub_at_pts` | insert a new subtitle at the playhead or a given time (4s, 1:02.5, 400ms) |
| `<c-enter>` | `new_sub_at_pts` | insert a new subtitle at the playhead or a given time (4s, 1:02.5, 400ms) |
| `j` | `relative 1` | move the cursor by N lines: 1 |
| `k` | `relative -1` | move the cursor by N lines: -1 |
| `.` | `seek_relative 1 --frames` | seek the video by a relative amount of frames or time: 1 frames |
| `,` | `seek_relative -1 --frames` | seek the video by a relative amount of frames or time: -1 frames |
| `h` | `seek_relative -1 --seconds` | seek the video by a relative amount of frames or time: -1 seconds |
| `l` | `seek_relative 1 --seconds` | seek the video by a relative amount of frames or time: 1 seconds |
| `H` | `seek_relative -5 --seconds` | seek the video by a relative amount of frames or time: -5 seconds |
| `L` | `seek_relative 5 --seconds` | seek the video by a relative amount of frames or time: 5 seconds |
| `;` | `sub_seek_to_boundary --start` | seek the video to the start or end of the current subtitle: start |
| `'` | `sub_seek_to_boundary --end` | seek the video to the start or end of the current subtitle: end |
| `o` | `sub_seek_to_other_boundary` | seek the video to the other end of the current subtitle |
| `-` | `zoom_waveform 1 --seconds` | zoom the waveform view by a relative time span: 1 seconds |
| `=` | `zoom_waveform -1 --seconds` | zoom the waveform view by a relative time span: -1 seconds |
| `z0` | `reset_waveform_zoom` | reset the waveform view's zoom and scroll to the defaults |
| `<c-->` | `zoom_waveform 1 --seconds` | zoom the waveform view by a relative time span: 1 seconds |
| `<c-=>` | `zoom_waveform -1 --seconds` | zoom the waveform view by a relative time span: -1 seconds |
| `<c-+>` | `zoom_waveform -1 --seconds` | zoom the waveform view by a relative time span: -1 seconds |
| `<c-0>` | `reset_waveform_zoom` | reset the waveform view's zoom and scroll to the defaults |
| `u` | `undo` | undo the last change (count times) |
| `<c-r>` | `redo` | redo the last undone change (count times) |
| `<c-.>` | `repeat_change` | repeat the last change (a count replaces the one it was typed with) |
| `m` | `await_char mark` | run a command with the next key typed as its argument: mark |
| `` ` `` | `await_char goto_mark` | run a command with the next key typed as its argument: goto_mark |
| `q` | `record_macro` | record keys into a register (upper case appends), or stop recording |
| `@` | `await_char play_macro` | run a command with the next key typed as its argument: play_macro |
| `<c-o>` | `jump_older` | go back to the line an earlier jump left (count times) |
| `<c-i>` | `jump_newer` | go forward again through the lines jumps left (count times) |
| `g;` | `change_older` | go back to where an earlier change was (count times; vim's g;) |
| `g,` | `change_newer` | go forward again through where the changes were (count times; vim's g,) |
| `<c-l>` | `unselect \| nohighlight` | clear the subtitle selection; hide the search highlight until the next search |
| `gg` | `goto_first` | move to the first subtitle line, or the line at the given count |
| `%` | `goto_percent` | move to the subtitle line the given count percent through the document |
| `z<enter>` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `z-` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `M` | `viewport_middle` | move to the middle of the visible viewport |
| `<c-g>` | `fileinfo` | show the file's name, whether it is modified and the line you are on |
| `zt` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `zb` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `z.` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `zz` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `<c-d>` | `half_page_down` | scroll down by half a viewport |
| `<c-u>` | `half_page_up` | scroll up by half a viewport |
| `<pagedown>` | `page_down` | scroll down by a full viewport |
| `<pageup>` | `page_up` | scroll up by a full viewport |
| `<c-f>` | `page_down` | scroll down by a full viewport |
| `<c-b>` | `page_up` | scroll up by a full viewport |
| `/` | `enter_mode search` | switch to the given editor mode: search |
| `?` | `enter_mode search_backward` | switch to the given editor mode: search_backward |
| `<c-n>` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-p>` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `n` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `N` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-j>` | `sub_move --below` | reorder the selected subtitles up or down the list: below |
| `<c-k>` | `sub_move --above` | reorder the selected subtitles up or down the list: above |
| `*` | `search_word` | search for the word under the text cursor, as vim's * and # |
| `#` | `search_word --backward` | search for the word under the text cursor, as vim's * and #: backward |
| `g*` | `search_word --anywhere` | search for the word under the text cursor, as vim's * and #: anywhere |
| `g#` | `search_word --anywhere --backward` | search for the word under the text cursor, as vim's * and #: anywhere backward |
| `ga` | `cycle_actor` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first |
| `gA` | `cycle_actor --reverse` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first: reverse |
| `gs` | `cycle_style` | cycle the style field through the styles in use and defined, most recently used (above this line) first |
| `gS` | `cycle_style --reverse` | cycle the style field through the styles in use and defined, most recently used (above this line) first: reverse |
| `<bar>` | `split_sub` | split the subtitle at the playhead or a given time (--pts 2s, 1:02.5, 400ms) |
| `x` | `split_sub` | split the subtitle at the playhead or a given time (--pts 2s, 1:02.5, 400ms) |
| `gh` | `sub_glue_prev` | extend the current subtitle's start to meet the previous one |
| `gl` | `sub_glue_next` | extend the current subtitle's end to meet the next one |
| `_` | `sub_merge` | merge the subtitle lines covered by a motion or selection |
| `y` | `sub_yank` | yank the subtitle lines covered by a motion or selection |
| `P` | `sub_paste --before` | paste clipboard subtitle lines after (or before) the selection: before |
| `gp` | `sub_paste --after --follow` | paste clipboard subtitle lines after (or before) the selection: after follow |
| `gP` | `sub_paste --before --follow` | paste clipboard subtitle lines after (or before) the selection: before follow |
| `]p` | `problem_next` | move to the next subtitle line with a problem |
| `[p` | `problem_previous` | move to the previous subtitle line with a problem |
| `v` | `enter_mode visual` | switch to the given editor mode: visual |
| `g[` | `adjust_volume -5` | adjust the playback volume by a relative amount: -5 |
| `g]` | `adjust_volume 5` | adjust the playback volume by a relative amount: 5 |
| `g(` | `adjust_playback_speed -0.1` | adjust the playback speed by a relative amount: -0.1 |
| `g)` | `adjust_playback_speed 0.1` | adjust the playback speed by a relative amount: 0.1 |
| `gm` | `toggle_mute` | toggle whether playback audio is muted |
| `gc` | `toggle_comment` | toggle the comment state of the selected subtitles |
| `gv` | `reselect_visual` | select the last visual selection again (vim's gv): from text normal mode the field's or the lines', whichever was left last; the lines' from timing mode |
| `&` | `repeat_substitute` | repeat the last :s with its flags, on this line or (--all) on every line |
| `g&` | `repeat_substitute --all` | repeat the last :s with its flags, on this line or (--all) on every line: all |
| `]k` | `seek_to_keyframe --next` | seek the video to a nearby keyframe: next |
| `[k` | `seek_to_keyframe --prev` | seek the video to a nearby keyframe: prev |
| `]c` | `seek_to_scene_change --next` | seek the video to a nearby scene change (found in the video band): next |
| `[c` | `seek_to_scene_change --prev` | seek the video to a nearby scene change (found in the video band): prev |
| `]g` | `goto_silence 1` | move to the next or previous gap between subtitle lines: 1 |
| `[g` | `goto_silence -1` | move to the next or previous gap between subtitle lines: -1 |
| `]l` | `language --next` | show the languages (-l), edit another one (a new code adds it; the video and CPS follow; --next and --prev cycle through them), or remove one without text (-d CODE), or put them in another order (--order ja,en: those first, the rest after): next |
| `[l` | `language --prev` | show the languages (-l), edit another one (a new code adds it; the video and CPS follow; --next and --prev cycle through them), or remove one without text (-d CODE), or put them in another order (--order ja,en: those first, the rest after): prev |
| `]r` | `ref --next` | show another language or the notes in the side column (--next and --prev cycle through them); or all the languages (all), or those listed (en,pl,ja), side by side: next |
| `[r` | `ref --prev` | show another language or the notes in the side column (--next and --prev cycle through them); or all the languages (all), or those listed (en,pl,ja), side by side: prev |
| `}` | `goto_silence 1` | move to the next or previous gap between subtitle lines: 1 |
| `{` | `goto_silence -1` | move to the next or previous gap between subtitle lines: -1 |
| `<lt>` | `seek_relative -0.5 --seconds` | seek the video by a relative amount of frames or time: -0.5 seconds |
| `<gt>` | `seek_relative 0.5 --seconds` | seek the video by a relative amount of frames or time: 0.5 seconds |
| `p` | `toggle_pause` | toggle video playback pause |
| `w` | `toggle_pause` | toggle video playback pause |
| `<space>` | `toggle_pause` | toggle video playback pause |
| `a` | `scroll_waveform -0.1` | scroll the waveform by a fraction of its visible span: -0.1 |
| `f` | `scroll_waveform 0.1` | scroll the waveform by a fraction of its visible span: 0.1 |
| `F` | `scroll_waveform -0.1` | scroll the waveform by a fraction of its visible span: -0.1 |
| `b,` | `sub_shift_time -1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame earlier |
| `b.` | `sub_shift_time 1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame later |
| `bf` | `sub_shift_time 1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame later |
| `bF` | `sub_shift_time -1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame earlier |
| `bh` | `sub_shift_time -500 --ms --start` | shift the selected subtitles' start or end time: moves the start time 500 ms earlier |
| `bl` | `sub_shift_time 500 --ms --start` | shift the selected subtitles' start or end time: moves the start time 500 ms later |
| `bk` | `snap_to_keyframe --start --next` | snap the selected subtitles' boundary to a nearby keyframe: start next |
| `bK` | `snap_to_keyframe --start --prev` | snap the selected subtitles' boundary to a nearby keyframe: start prev |
| `b(` | `snap_to_keyframe --start --prev` | snap the selected subtitles' boundary to a nearby keyframe: start prev |
| `b)` | `snap_to_keyframe --start --next` | snap the selected subtitles' boundary to a nearby keyframe: start next |
| `bc` | `snap_to_scene_change --start --next` | snap the selected subtitles' boundary to a nearby scene change (found in the video band): start next |
| `bC` | `snap_to_scene_change --start --prev` | snap the selected subtitles' boundary to a nearby scene change (found in the video band): start prev |
| `b{` | `snap_sub_boundary --start --prev` | snap the current subtitle's boundary to a neighboring one: start prev |
| `bg` | `sub_glue_prev` | extend the current subtitle's start to meet the previous one |
| `bp` | `play_region_around --start` | play a short region around the current subtitle's boundary: start |
| `bb` | `sub_set_time --start` | set the selected subtitles' start or end time to the current pts: start |
| `e,` | `sub_shift_time -1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame earlier |
| `e.` | `sub_shift_time 1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame later |
| `ef` | `sub_shift_time 1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame later |
| `eF` | `sub_shift_time -1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame earlier |
| `eh` | `sub_shift_time -500 --ms --end` | shift the selected subtitles' start or end time: moves the end time 500 ms earlier |
| `el` | `sub_shift_time 500 --ms --end` | shift the selected subtitles' start or end time: moves the end time 500 ms later |
| `ek` | `snap_to_keyframe --end --next` | snap the selected subtitles' boundary to a nearby keyframe: end next |
| `eK` | `snap_to_keyframe --end --prev` | snap the selected subtitles' boundary to a nearby keyframe: end prev |
| `e(` | `snap_to_keyframe --end --prev` | snap the selected subtitles' boundary to a nearby keyframe: end prev |
| `e)` | `snap_to_keyframe --end --next` | snap the selected subtitles' boundary to a nearby keyframe: end next |
| `ec` | `snap_to_scene_change --end --next` | snap the selected subtitles' boundary to a nearby scene change (found in the video band): end next |
| `eC` | `snap_to_scene_change --end --prev` | snap the selected subtitles' boundary to a nearby scene change (found in the video band): end prev |
| `e}` | `snap_sub_boundary --end --next` | snap the current subtitle's boundary to a neighboring one: end next |
| `eg` | `sub_glue_next` | extend the current subtitle's end to meet the next one |
| `ep` | `play_region_around --end` | play a short region around the current subtitle's boundary: end |
| `ee` | `sub_set_time --end` | set the selected subtitles' start or end time to the current pts: end |
| `sh` | `karaoke_previous_boundary` | pick the current subtitle's previous karaoke syllable boundary |
| `sl` | `karaoke_next_boundary` | pick the current subtitle's next karaoke syllable boundary |
| `s,` | `karaoke_shift_boundary -1 --frames` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: -1 frames |
| `s.` | `karaoke_shift_boundary 1 --frames` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: 1 frames |
| `sF` | `karaoke_shift_boundary -1 --frames` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: -1 frames |
| `sf` | `karaoke_shift_boundary 1 --frames` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: 1 frames |
| `sH` | `karaoke_shift_boundary -10 --ms` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: -10 ms |
| `sL` | `karaoke_shift_boundary 10 --ms` | move the picked karaoke syllable boundary, or the one nearest the playhead, by frames or time: 10 ms |
| `ss` | `karaoke_set_boundary` | move a karaoke syllable boundary of the current subtitle to the current pts |
| `sp` | `karaoke_play_boundary` | play half a second either side of the picked karaoke boundary, or the one nearest the playhead |
| `sr` | `karaoke_play_syllable` | play one karaoke syllable of the current subtitle: the one after the picked boundary, or the first |
| `sx` | `karaoke_split_syllable` | split the current subtitle's karaoke syllable under the playhead at the playhead |
| `sj` | `karaoke_join_syllable` | join a karaoke syllable of the current subtitle with the next one: the one after the picked boundary, or the one under the playhead |
| `\` | `unglue_next` | move boundaries without autoglue in the next command |
| `B` | `sub_set_time --start` | set the selected subtitles' start or end time to the current pts: start |
| `E` | `sub_set_time --end --chain` | set the selected subtitles' start or end time to the current pts: end chain |
| `r` | `play_current_subtitle` | play the video over the current subtitle's time range |
| `J` | `merge_next` | merge the next subtitle into the current one (texts on separate lines), staying in the current mode |
| `T` | `enter_mode timing` | switch to the given editor mode: timing |
| `gj` | `merge_next` | merge the next subtitle into the current one (texts on separate lines), staying in the current mode |
| `<c-s-enter>` | `sub_insert --before` | insert a new blank subtitle before or after the selection: before |

## visual

A selection of whole lines (`V`): `J` joins them into one, `gJ` without the space.

| Keys | Runs | Does |
| --- | --- | --- |
| `<esc>` | `exit_visual` | leave visual mode for normal mode, clearing the selection; gv selects it again |
| `v` | `exit_visual` | leave visual mode for normal mode, clearing the selection; gv selects it again |
| `o` | `swap_selection_ends` | swap the active end of the current selection |
| `j` | `relative 1` | move the cursor by N lines: 1 |
| `k` | `relative -1` | move the cursor by N lines: -1 |
| `gg` | `goto_first` | move to the first subtitle line, or the line at the given count |
| `%` | `goto_percent` | move to the subtitle line the given count percent through the document |
| `G` | `goto_absolute` | move to the subtitle line at the given count, or the last line |
| `<enter>` | `goto_counted_subtitle` | move to the subtitle line at the given count |
| `z<enter>` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `z-` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `M` | `viewport_middle` | move to the middle of the visible viewport |
| `<c-g>` | `fileinfo` | show the file's name, whether it is modified and the line you are on |
| `zt` | `scroll_cursor --top` | scroll the grid so the current subtitle is at the top, middle or bottom: top |
| `zb` | `scroll_cursor --bottom` | scroll the grid so the current subtitle is at the top, middle or bottom: bottom |
| `z.` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `zz` | `scroll_cursor --middle` | scroll the grid so the current subtitle is at the top, middle or bottom: middle |
| `<c-d>` | `half_page_down` | scroll down by half a viewport |
| `<c-u>` | `half_page_up` | scroll up by half a viewport |
| `<pagedown>` | `page_down` | scroll down by a full viewport |
| `<pageup>` | `page_up` | scroll up by a full viewport |
| `<c-f>` | `page_down` | scroll down by a full viewport |
| `<c-b>` | `page_up` | scroll up by a full viewport |
| `:` | `enter_mode command_line` | switch to the given editor mode: command_line |
| `/` | `enter_mode search` | switch to the given editor mode: search |
| `?` | `enter_mode search_backward` | switch to the given editor mode: search_backward |
| `n` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `N` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-n>` | `search_next` | move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-p>` | `search_previous` | move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md) |
| `<c-l>` | `unselect \| nohighlight` | clear the subtitle selection; hide the search highlight until the next search |
| `T` | `enter_mode timing` | switch to the given editor mode: timing |
| `<c-j>` | `sub_move --below` | reorder the selected subtitles up or down the list: below |
| `<c-k>` | `sub_move --above` | reorder the selected subtitles up or down the list: above |
| `ga` | `cycle_actor` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first |
| `gA` | `cycle_actor --reverse` | cycle the actor field through the actors of the nearby lines, most recently used (above this line) first, then the document's others, most used first: reverse |
| `gs` | `cycle_style` | cycle the style field through the styles in use and defined, most recently used (above this line) first |
| `gS` | `cycle_style --reverse` | cycle the style field through the styles in use and defined, most recently used (above this line) first: reverse |
| `gc` | `toggle_comment` | toggle the comment state of the selected subtitles |
| `gh` | `sub_glue_prev` | extend the current subtitle's start to meet the previous one |
| `gl` | `sub_glue_next` | extend the current subtitle's end to meet the next one |
| `gj` | `merge_next` | merge the next subtitle into the current one (texts on separate lines), staying in the current mode |
| `\` | `unglue_next` | move boundaries without autoglue in the next command |
| `!` | `sub_shift_time -1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame earlier |
| `@` | `sub_shift_time 1 --frames --start` | shift the selected subtitles' start or end time: moves the start time 1 frame later |
| `#` | `sub_shift_time -1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame earlier |
| `$` | `sub_shift_time 1 --frames --end` | shift the selected subtitles' start or end time: moves the end time 1 frame later |
| `ct` | `start_field_edit text` | begin editing a subtitle field: text |
| `cc` | `start_field_edit text --clear` | begin editing a subtitle field: text clear |
| `ca` | `start_field_edit actor` | begin editing a subtitle field: actor |
| `cA` | `start_field_edit actor --clear` | begin editing a subtitle field: actor clear |
| `cs` | `start_field_edit style` | begin editing a subtitle field: style |
| `cS` | `start_field_edit style --clear` | begin editing a subtitle field: style clear |
| `cn` | `start_field_edit note` | begin editing a subtitle field: note |
| `cN` | `start_field_edit note --clear` | begin editing a subtitle field: note clear |
| `]p` | `problem_next` | move to the next subtitle line with a problem |
| `[p` | `problem_previous` | move to the previous subtitle line with a problem |
| `d` | `visual_apply sub_delete` | apply a subtitle operator (delete, yank, merge) to the selection: sub_delete |
| `x` | `visual_apply sub_delete` | apply a subtitle operator (delete, yank, merge) to the selection: sub_delete |
| `y` | `visual_apply sub_yank` | apply a subtitle operator (delete, yank, merge) to the selection: sub_yank |
| `p` | `sub_paste_text` | replace the selected subtitles' text with the clipboard, one line each, keeping their timing; the replaced subtitles go to the unnamed register (the visual_paste_swaps setting) unless --keep |
| `P` | `sub_paste_text --keep` | replace the selected subtitles' text with the clipboard, one line each, keeping their timing; the replaced subtitles go to the unnamed register (the visual_paste_swaps setting) unless --keep: keep |
| `_` | `visual_apply sub_merge` | apply a subtitle operator (delete, yank, merge) to the selection: sub_merge |
| `J` | `join_selection` | join the selected text rows (text visual) or subtitles (line visual) into one, as vim's visual J; --no-space joins as they are (gJ) |
| `gJ` | `join_selection --no-space` | join the selected text rows (text visual) or subtitles (line visual) into one, as vim's visual J; --no-space joins as they are (gJ): no-space |
| `K` | `relative -1` | move the cursor by N lines: -1 |
| `V` | `exit_visual` | leave visual mode for normal mode, clearing the selection; gv selects it again |
| `t` | `toggle_current_selection` | toggle whether the current subtitle line is selected |

## command_line

The `:` command line, and the `/` search prompt.

| Keys | Runs | Does |
| --- | --- | --- |
| `<esc>` | `cmdline_cancel` | cancel the command line and return to the previous mode |
| `<enter>` | `cmdline_execute` | run the command line |
| `<left>` | `cmdline_move_left` | move the command line cursor left |
| `<c-b>` | `cmdline_move_left` | move the command line cursor left |
| `<right>` | `cmdline_move_right` | move the command line cursor right |
| `<c-f>` | `cmdline_move_right` | move the command line cursor right |
| `<home>` | `cmdline_move_home` | move the command line cursor to the start |
| `<c-a>` | `cmdline_move_home` | move the command line cursor to the start |
| `<end>` | `cmdline_move_end` | move the command line cursor to the end |
| `<c-e>` | `cmdline_move_end` | move the command line cursor to the end |
| `<backspace>` | `cmdline_delete_backward` | delete the character before the cursor |
| `<c-h>` | `cmdline_delete_backward` | delete the character before the cursor |
| `<delete>` | `cmdline_delete_forward` | delete the character under the cursor |
| `<c-d>` | `cmdline_delete_forward` | delete the character under the cursor |
| `<a-b>` | `cmdline_move_word_left` | move the cursor one word left |
| `<a-f>` | `cmdline_move_word_right` | move the cursor one word right |
| `<c-w>` | `cmdline_delete_previous_word` | delete the word before the cursor |
| `<c-u>` | `cmdline_delete_to_start` | delete from the cursor to the start of the line |
| `<up>` | `cmdline_history_previous` | recall the previous command line history entry |
| `<down>` | `cmdline_history_next` | recall the next command line history entry |
| `<c-p>` | `cmdline_history_previous_any` | recall the previous history entry, whatever has been typed |
| `<c-n>` | `cmdline_history_next_any` | recall the next history entry, whatever has been typed |
| `<c-c>` | `cmdline_cancel` | cancel the command line and return to the previous mode |
| `<tab>` | `cmdline_complete` | complete the command line's current word |
| `<s-tab>` | `cmdline_complete_backward` | complete the command line's current word, cycling backward |
| `<c-v>` | `cmdline_paste` | paste the clipboard into the command line |
| `<c-r>` | `await_char cmdline_register` | run a command with the next key typed as its argument |

## Unbound

Commands no key runs out of the box. Bind one with `:bind` or a line of your bindings.txt, `mode keys command [args...]`; the ones marked key only are not ex commands, so a key is the only way to run them.

| Command | Does |
| --- | --- |
| `actor_rename` | rename an actor on every line that uses it (to an existing name, merging the two) |
| `actors` | list the actors with their line counts |
| `add_to_number` | add N (times the count) to the number under or after the cursor on its line: 1 does what vim's <c-a> does, -1 its <c-x> (no key is bound: <c-x> is the palette) |
| `align` | snap the selected subtitles' boundaries to the nearest frames |
| `audio` | show, set, or clear the document's remembered audio file |
| `audio_device` | show or change the audio output device |
| `audio_devices` | list audio output devices, playing through the selected one on enter |
| `audio_track` | choose the media's audio track (1-based) for playback and the spectrogram; without a number, list the tracks; - clears the choice |
| `autoupdate` | download and install the newest build of moosub |
| `bind` | add or replace a keybinding at runtime (same syntax as bindings.txt), saved to the user's bindings.txt |
| `bindings` | list every current keybinding |
| `burned` | show or set the languages the lines' text is on screen in (ja, ja en); - for none, auto for the document's Burned In |
| `change_line` | delete the current line and enter insert mode (key only) |
| `changes` | list the change list, oldest first |
| `close_overlay` | close the active popup and return to normal mode |
| `close_tab` | close the current tab, refusing on the last tab or unsaved changes |
| `conflicts` | list what the last merge of the file's changes on disk kept your side of; enter goes to its line, t takes the disk's |
| `cquit` | quit the app with an error exit code (1 unless given), discarding unsaved changes |
| `delete_line` | delete the current line (key only) |
| `delete_line_or_sub` | delete the current text line; on a subtitle with no text, delete the subtitle itself |
| `dur` | set the lines' duration, moving the end (:dur 2.5s) |
| `e` | open a subtitle file in place of the active document, or without one reload it from disk; refuses if it has unsaved changes |
| `e!` | open a subtitle file in place of the active document, or without one reload it from disk; discards unsaved changes |
| `edit_scripts` | edit the document's [scripts] in $VISUAL or $EDITOR, as one undo step |
| `end_time` | set the lines' end time, absolute or relative (:end +100ms) |
| `export` | write one language as ASS (the one edited, unless given), next to the file as NAME.LANG.ass unless a path is given (export [LANG] [PATH]) |
| `fade` | fade the subtitles in or out of black or white (:fade in 300) |
| `field_paste` | paste the clipboard before or after the cursor |
| `field_yank_line` | yank the current line to the clipboard |
| `fit_video` | size the video pane to the picture, so it shows no bars |
| `goto_selection_start` | move to the start of the current selection |
| `goto_subtitle_number` | move to the subtitle line at the given 1-based number |
| `help` | list all commands, or show one's full help and the keys bound to it |
| `insert_literal` | type one character into the field at the cursor as it is; after await_char, the next key (vim's insert-mode <c-v>) (key only) |
| `jumps` | list the jump list, oldest first |
| `keys` | list the bindings of a chord in every mode, or those that run a command |
| `keystats` | list the keys that ran nothing, then the key bindings by use, the unused last |
| `lang_copy` | copy the selected lines' text in one language (or the note) to another |
| `lang_move` | move the selected lines' text in one language (or the note) to another, leaving the first empty |
| `lang_swap` | swap the selected lines' texts in two languages (or a language and the note) |
| `languages` | open the languages popup: J and K move the language selected, d removes it (when it has no text), <enter> edits it |
| `last_non_blank` | move the cursor to the last non-blank character of the row (key only) |
| `line` | select the current line and count-1 below, whole (vim's _); alone, go to the first non-blank count-1 lines down (key only) |
| `lint` | list every problem the checkers find |
| `marks` | list the marks |
| `metadata` | open the script metadata (Script Info) editor popup |
| `metadata_set_fields` | commit the metadata edit popup's working copy to the document (key only) |
| `mute` | show, set, or toggle whether playback audio is muted |
| `new_tab` | open a subtitle file, or a new empty document, in a new tab |
| `next_tab` | switch to the next tab, or to tab count (from 1) |
| `normal_once` | run one normal-mode command, then go back to insert mode (vim's insert-mode <c-o>) (key only) |
| `oldfiles` | list the files opened lately, newest first; enter opens one |
| `oldfiles_open` | close the recent files and open the one picked, as :e (key only) |
| `open_include` | open the file the current line includes, in a tab |
| `palette_pick` | close the palette and type a command's name on the command line (key only) |
| `postprocess` | show or set the script call that makes the lines' events (- clears it) |
| `prev_tab` | switch to the previous tab (count tabs back) |
| `qa` | quit the app, refusing if any document has unsaved changes |
| `qa!` | quit the app, discarding unsaved changes |
| `recover` | load the recovery copy of the active document, newer than its file, as unsaved changes |
| `registers` | list what the registers hold |
| `reload_bindings` | apply the user's bindings.txt again, after editing it |
| `request_quit` | quit the app, refusing if there are unsaved changes |
| `reset_playback_speed` | reset the playback speed to 1.0 |
| `resize_sub` | set the selected subtitles' start or end time to a given time (2s, 1:02.5, 400ms) |
| `save_audio_sample` | save the selected subtitles' audio to a WAV file |
| `save_screenshot` | save a screenshot of the current video frame |
| `saveas` | save the active document to another file and carry on in that one, refusing to replace an existing file |
| `saveas!` | save the active document to another file and carry on in that one, replacing the file if it exists |
| `scroll_grid` | scroll the grid's visible window without moving the cursor |
| `scroll_line_down` | scroll the viewport down by count lines, the cursor kept in view (vim's <c-e>) |
| `scroll_line_up` | scroll the viewport up by count lines, the cursor kept in view (vim's <c-y>) |
| `seek` | seek to a time and select the line there (:seek 1:02.5) |
| `select_subtitle_number` | move to and select the subtitle line at the given 1-based number |
| `set` | show or change settings, as vim's :set: alone lists the changed ones, `all` every one; X turns an on/off one on, noX off, X! or invX toggles, X? shows it with what it is for, X& resets, X=value or X value sets |
| `set_scripts` | set the document's scripts (key only) |
| `shift` | move the lines' start and end together (:shift +300ms) |
| `snap` | line the current line's included lines up with this video's scene cuts, where they're a frame or two off the included file's |
| `snap_to_nearest_keyframe` | snap the selected subtitles' boundary to the nearest keyframe, either way |
| `snap_to_nearest_scene_change` | snap the selected subtitles' boundary to the nearest scene change, either way |
| `sort_subs` | sort the selected subtitles (a range, a visual selection, else all) by a given field |
| `speed` | show or set the playback speed |
| `spell_replace_word` | replace the word under the cursor (z='s choice) (key only) |
| `spellcheck_next` | move to the next subtitle line with a misspelled word |
| `spellcheck_previous` | move to the previous subtitle line with a misspelled word |
| `start` | set the lines' start time, absolute or relative (:start +100ms) |
| `stats` | show how far each language is: lines with text, words, characters, the longest line, and the lines' average duration |
| `stretch` | rescale the lines' times so they span T1 to T2; relative edges move the first start and last end (:stretch 1:00 2:00, :stretch -1f +4f) |
| `style_add` | add a new style after the selected one (in the styles popup only) |
| `style_delete` | delete a style (in the styles popup only) |
| `style_duplicate` | duplicate a style, inserting the copy right after it |
| `style_move` | move a style up/down by a relative offset (in the styles popup only) |
| `style_paste` | give a style the yanked definition (or a copied ASS Style: line), keeping its name |
| `style_rename` | rename a style, updating any events that reference it |
| `style_set_fields` | replace a style by a Style: line, or by the edit popup's working copy |
| `style_yank` | yank a style's definition (as an ASS Style: line) |
| `styles` | open the style list popup |
| `sub_copy_to` | copy the lines of the range (:t) to after the line given (0 for the top) |
| `sub_merge_karaoke` | merge the selected subtitles, adding karaoke tags between them |
| `sub_move_to` | move the lines of the range (:m) to after the line given (0 for the top) |
| `sub_place_at_frame` | move the selected subtitles to start at the current pts |
| `sub_split_karaoke` | split the selected subtitles on their karaoke (\k) tags |
| `substitute` | replace a regex in the subtitles' text (:s/pattern/replacement/gi) |
| `theme` | show or change the active theme |
| `themes` | list themes, applying the selected one on enter |
| `trust_scripts` | run the document's scripts from now on |
| `tutor` | open a short hands-on tutorial in a new tab |
| `unbind` | remove a keybinding (mode + keys only), saved to the user's bindings.txt |
| `unmute` | unmute playback audio |
| `unset` | reset a setting to its default value |
| `untrust_scripts` | stop running the document's scripts |
| `version` | show which build of moosub this is |
| `viewport_bottom` | move to the bottom of the visible viewport |
| `viewport_top` | move to the top of the visible viewport |
| `volume` | show or set the playback volume |
| `w!` | save the active document, even over changes to its file not folded in yet |
| `wall` | save every document with unsaved changes |
| `worktime` | list how long each document was worked on, without breaks |
| `wq` | save the active document, then close it |
| `wq!` | save the active document, even over changes to its file not folded in yet, then close it |
| `xall` | save every document with unsaved changes, then quit the app |
| `xit!` | as :xit, saving even over changes to its file not folded in yet |
