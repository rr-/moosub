# Search syntax

`/` searches down, `?` up; `n` and `N` repeat it. The pattern is a regex
(smartcase: all lowercase ignores case, any capital makes it exact; `\c`
and `\C` force either). Typed in the prompt, a search is

    /pattern/@column/offset

Everything after the pattern's closing slash is optional. Going up, `?`
is the delimiter: `?pattern?@column?offset`. A slash inside the pattern
is written `\/` (and `\?` going up, which is a literal `?`).

## Column

By default a search looks in every column of every line, languages that
are not on screen included (`:set search_all_columns=false` keeps it in
the column being edited). `@` after the pattern picks one:

| Suffix | Looks in |
| --- | --- |
| `@s` | style |
| `@a` | actor |
| `@t` | text, the language being edited |
| `@n` | note |
| `@ja`, `@en`, `@pl` | that language, wherever the line has it: shown or not |
| `@` alone | `search_all_columns` flipped: the column being edited when it is on, every column when it is off |

A name of two or more letters is a language key; the single letters are
the fields above. Anything else (`@x`) flashes an error naming the valid
ones. A match in a language that is neither the text nor the note moves
to its subtitle, but there is no cursor to put on it.

    /mako/@a        the actor column only
    /hello/@ja      Japanese text
    ?hello?@en      upwards, in English
    /hello/@        only the column being edited (with the default setting)

## Offset

As in vim, an offset says where the cursor lands from a match, and `n`
and `N` keep it:

| Offset | Lands |
| --- | --- |
| `e`, `e+1`, `e-2` | on the match's last character, moved by that many characters |
| `s`, `s-1`, `b+2` | on its first character, moved likewise |
| `+1`, `-2` | that many subtitles after or before the match's subtitle |

The column comes before the offset: `/foo/@a/e`. Without a column the
offset follows the slash directly: `/foo/e`.

Not done: chained searches (`/foo/;/bar`).

## `:s`

`:s` takes no `@`: it edits the column being edited. `:s//x/` reuses the
last search's pattern without its column and offset.

In the replacement `&` is the whole match (`\&` a literal one), `~` the
last replacement, and `\1`, `\g<name>` the groups. Flags: `g` every
match, `i` and `I` ignoring case or not, `n` only count the matches, `e`
no error when nothing matches, and a first `&` keeps the last `:s`'s
flags. `:s`, `:&` and `:&&` repeat the last `:s` (the last one's flags
with `&&`) on the range; `&` repeats it on this line and `g&` on every
line. Left out: the `c` flag.

`g*` and `g#` search for the word under the cursor as `*` and `#` do,
without the word boundaries.

`gn` and `gN` take the last search's match under the cursor, else the next
(the previous) one, as a text object: `cgn` changes it, `dgn` deletes it,
and `.` repeats that on the match after. They look only in the text being
edited, wrapping round its ends. In normal mode they move the cursor to the
match's start rather than start visual mode.

## `:g`, `:v`, `:norm`

`:g/pat/cmd` runs the ex command `cmd` on each line of the range (all
lines without one) whose text matches `pat`, `:v/pat/cmd` and `:g!/pat/cmd`
on each that does not; `:g/pat/d`, `:g/pat/s/a/b/` and `:g/pat/norm Ax`
work, and with no command the cursor just goes to the last match. The
pattern becomes the last search, an empty one is the last search, and `\/`
is a slash. `:norm {keys}` (`:normal`) types `keys` in normal mode on each
line of its range (the current line without one); an unfinished command
or insert mode ends as if by `<esc>`. Lines are followed by identity, so
a command that deletes lines does not skip the ones after. One `:g` or
`:norm` is one undo step. `:g` inside `:g` is refused.
