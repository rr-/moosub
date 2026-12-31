# Proposal: the Lua surface for motions, registers and regexes

Status: a design, reviewed (see Decisions at the end); round 1 is being
implemented. The API reference (`docs/lua-api.md`) is generated
from `crates/moosub-lua/src`; this file is hand-written and goes away
(or folds into that reference) when the surface lands.

## Where we are

Lua commands are `Edit`s only. `moosub.command` registers a
`Handler::edit` (`plugins.rs`, `LuaCommand`), whose `run(cx, args)` gets
the count as `args.count` and reaches the editor through `moosub.Cx`.
The files in `commands/` use it for what only needs lines, settings,
`cx:run` and friends. What still lives in Rust (`crates/moosub-core/src/cmd`)
by kind, from the registry (`relative`, `sub_delete`, `sub_yank` and
`sub_merge` are Lua: `commands/motions.lua`, `commands/operators.lua`):

| kind | commands |
|---|---|
| `Motion` (5) | `goto_silence`, `search_next`, `search_previous`, `spellcheck_next`, `spellcheck_previous` |
| `FieldMotion` (25) | `char`, `word`, `word_end`, `big_word`, `big_word_end`, `field_home`, `home`, `field_end`, `end`, `line`, `up`, `down`, `row_down`, `row_up`, `line_down`, `line_up`, `find`, `till`, `repeat_find`, `repeat_find_opposite`, `matching_delimiter`, `inner_quote`, `around_quote`, `inner_delimited`, `around_delimited` |
| `FieldOperator` (6) | `field_yank`, the two cuts (`d`, `c`) and the three case operators (lower, upper, swap) |
| register users among the `Edit`s | `sub_paste`, `sub_paste_text`, `smart_paste`, `field_paste`, `cmdline_paste`, `cmdline_register`, `style_yank`, `style_paste`, `sub_yank_line`, `sub_delete_line`, `delete_line_or_sub`, `join_lines` |
| regex users among the `Edit`s | `substitute`, plus `search_word` and the `search_*` motions |

Two things to keep in view:

- Dot-repeat is `repeat_change` (`.`; `<c-.>` in timing mode, where
  `.` steps a frame). It replays the keys of the last change
  (`input/repeat.rs`), so a Lua command bound to a key repeats with no
  help from the surface; one run any other way (`:lua`, a callback) does not, and "dot-repeat" below keeps that open.
- There are no undo groups yet (`joins_undo`, consecutive nudges as one
  step; see `cmd/mod.rs`). Undo grouping today is the single dispatch
  around one top-level command.

## Principles

1. Mirror the Rust traits by name. `Motion`, `Operator`, `FieldMotion`,
   `FieldOperator` become `moosub.motion`, `moosub.operator`,
   `moosub.field_motion`, `moosub.field_operator`, each next to
   `moosub.command` and taking a spec table the same way (`name`,
   `description`, `aliases`, `args`, `complete`, plus the kind's
   function).
2. The type system keeps its guarantees. A motion's context cannot edit,
   as `MotionCx` cannot; an operator runs inside the one undo step as
   `Cx` does. Lua gets the same split: `moosub.MotionCx` (read only) and
   the existing `moosub.Cx`.
3. Rust resolves what is shared, Lua gets the answer. The three line
   operators each repeat the same case analysis (doubled with a
   selection, doubled with a count, to a target). Lua gets the span
   already resolved to line numbers, so none of it is rewritten in Lua.
4. Names follow the current API: 1-based lines and bytes, inclusive
   ranges (`first`, `last`, as `Match` has them), times in ms, `cx:` verbs
   (`cx:line`, `cx:set_current`, `cx:flash`), `args.count`.

## 1. Registration

```lua
---@class moosub.MotionSpec
---@field name string
---@field description string?
---@field aliases string[]?
---@field hidden boolean?
---@field args (string|moosub.Arg|moosub.ArgGroup)[]?
---@field target fun(cx: moosub.MotionCx, args: moosub.CommandArgs): integer?
function moosub.motion(spec: moosub.MotionSpec)
```

Registers a motion: a line the cursor goes to. `target` returns the
line number, or nil to stay (as `Motion::target` returns `None`). It
runs for a bare key press and in the middle of an operator, so it must
not edit; `args.count` is the count typed (nil when none).

```lua
---@class moosub.OperatorSpec
---@field name string
---@field description string?
---@field aliases string[]?
---@field hidden boolean?
---@field args (string|moosub.Arg|moosub.ArgGroup)[]?
---@field run fun(cx: moosub.Cx, span: moosub.Span, args: moosub.CommandArgs)
function moosub.operator(spec: moosub.OperatorSpec)
```

Registers an operator: acts on the lines up to a motion's target, or on
the current ones when doubled (`dd`), or on the selection. It runs inside
the undo step of the key that finished it.

```lua
---@class moosub.Span
---@field first integer   first line, 1-based
---@field last integer    last line, inclusive, first <= last
---@field count integer   how many lines it covers
---@field contiguous boolean   every line from first to last; false for a selection
function moosub.Span:lines(): integer[]   -- every line, ascending
```

`lines()` is the whole truth: a selection can be non-contiguous
(`toggle_current_selected`), so `first` and `last` are only its ends,
kept as a convenience for the operators that act on a run. A span a
motion or a count made is a range inside, not a list: pass it whole to
`cx:yank_lines` and `cx:delete_lines` rather than building `lines()`. The
operator machinery resolves the span before `run` is called, as
`SubYank` and `SubDelete` do: with a selection, the selected lines;
`Span::To`, from the current line to the target; doubled, the current
line and `count - 1` after it, clamped. An operator on a document with
no current line is not run.

`hidden = true` on any of the specs (and on `moosub.command`) is
`Spec::hidden`: the command can be dispatched (bound to a key, run by
`cx:run`) but is not listed, completed or typable after `:`.

`Span` is what `Span::Doubled` and `Span::To` plus the selection and the
count collapse to. `span.doubled` says the key was typed twice, for an
operator whose doubled form is not "the current line and `count - 1`
after it": `sub_merge`'s is the current line and the next. It has no
`selected` flag: for that (`sub_delete` leaving visual mode) an operator
asks `cx:mode()`.

```lua
---@class moosub.FieldMotionSpec
---@field name string
---@field description string?
---@field args ...
---@field range fun(edit: moosub.FieldView, operator: string?, args: moosub.CommandArgs): moosub.ByteRange?
---@field after_operator fun(edit: moosub.Field, args: moosub.CommandArgs)?
function moosub.field_motion(spec: moosub.FieldMotionSpec)

---@class moosub.FieldOperatorSpec
---@field name string
---@field run fun(cx: moosub.Cx, range: moosub.ByteRange, args: moosub.CommandArgs)
function moosub.field_operator(spec: moosub.FieldOperatorSpec)
```

`range` is `FieldMotion::range`: the bytes an operator acts on, nil for
nothing; `operator` is the operator's name (nil for a visual selection)
so `cw` can span differently. `after_operator` is `FieldMotion`'s hook for
`dfx` setting the last find. A field motion with no operator moves the
cursor to the range's end (`FieldMotion::navigate`), unless the spec also
gives `navigate`.

### Contexts

```lua
---@class moosub.MotionCx   -- read only
function moosub.MotionCx:count(): integer
function moosub.MotionCx:line(i: integer): moosub.Line
function moosub.MotionCx:current(): integer?
function moosub.MotionCx:viewport(): integer, integer   -- top, height
```

Round 1 has only these four, what `relative` needs and the obvious
reads; the rest (`setting`, `search`, `problems`, `flash`, scrolling) is
added with the motion that needs it. It has no writes.

These are the `Cx` methods of the same names that `MotionCx` can do in
Rust (it holds the whole editor to read, and only the viewport and the
flash to change). The edit methods (`edit`, `insert`, `remove`,
`set_current`, `run`, ...) do not exist on it: calling one is a Lua
error, `attempt to call a nil value`, not a runtime check. Making
`moosub.Cx` and `moosub.MotionCx` two classes is what keeps a motion
unable to edit, so an operator can run it freely.

```lua
---@class moosub.FieldView   -- what a field motion reads
function moosub.FieldView:text(): string
function moosub.FieldView:cursor(): integer              -- byte, from 1
function moosub.FieldView:selection(): moosub.ByteRange? -- visual mode
function moosub.FieldView:last_find(): {char: string, kind: "find"|"till", forward: boolean}?
function moosub.FieldView:preferred_col(): integer?

---@class moosub.Field : moosub.FieldView  -- an edit of the field text
function moosub.Field:set_cursor(byte: integer)
function moosub.Field:set_text(text: string)
function moosub.Field:replace(first: integer, last: integer, text: string)
function moosub.Field:set_last_find(find: ...)
function moosub.Cx:field(): moosub.Field?     -- nil outside a field edit

---@class moosub.ByteRange
---@field first integer
---@field last integer   -- inclusive, last = first - 1 for empty
```

All offsets are bytes on character boundaries, 1-based and inclusive:
the same convention `moosub.Match` has, so `text:sub(r.first, r.last)`
works and a `Regex:find` result is a `ByteRange` as it stands.

### Counts

A motion or operator gets `args.count` when typed (nil otherwise), as an
`Edit` does today; `2d3w` is multiplied in Rust (`resolve_count`) before
Lua sees it. Rust keeps that: Lua never sees the two counts. One gap:
`cx:run(name, ...)` cannot pass a count to the command it runs, and
motions often need it (`cx:run("relative", "1")` times a count of 5).
Add `cx:run_counted(count, name, ...)`; keep `cx:run` as the count-less
spelling (a nested command gets no count, as `Cx::run` does now).

## 2. Registers

moosub has vim's register file (`moosub-document/src/registers.rs`), not a
single clipboard:

- `"` is the unnamed register, what a command uses when none is typed.
  It points at the register written last, so a yank into `a` leaves `"`
  holding it too, and a plain yank is one copy.
- `a`-`z` are named; `A`-`Z` append to the lowercase one (whole subtitles
  are added to its list of lines).
- `0` is the last yank. A yank with no register sets it; a delete does
  not, so it survives the deletes that follow.
- `_` is the black hole: writes vanish, reads find nothing.

- `1`-`9` are the delete history: a delete of whole lines moves them
  down a place and takes `1`; `-` is the last smaller delete.

Left out: `+` and `*` (the OS clipboard, which the frontend keeps in step
with `"`; see the hard case below).

Each register keeps what the clipboard did: text, a linewise flag, and,
after a grid yank, the whole subtitles as shared `Arc`s (no text is
copied; the text of a register of subtitles is joined only when asked
for).

`"x` before a command names the register for it, before or after a count
(`"a3yy`, `3"ayy`), in timing and visual mode and the field editor's
normal and visual mode; the footer shows it with the pending keys. It
applies to one command. Every yank, delete, cut and paste honours it.
Deleted subtitles go to the unnamed register, as in vim, unless another
is typed: `"add` puts the lines in `a`.

What a script sees:

```lua
args.register   -- string?: the register typed before the command, nil if none
```

```lua
function moosub.Cx:yank_lines(lines: integer[]|moosub.Span, reg: string?)
function moosub.Cx:delete_lines(lines: integer[]|moosub.Span, reg: string?)
function moosub.Cx:register(reg: string): string?, boolean?, integer?
```

`yank_lines` puts the lines in `reg` (default `"`), timing and all,
sharing them with the document. The lines need not be contiguous.
`delete_lines` removes them in one call: one undo step, the cursor at the
first removed position and the selection dropped, as `sub_delete` does;
never loop `cx:remove` for it. It keeps them only when `reg` is given.
A name that is no register is an error, "no register 'x'". `cx:register`
reads one: its text, whether it is whole lines, how many subtitles; all
nil when it is empty. `:registers` (`:reg`, `:display`) lists them.

An operator's `span` goes to these two whole, and a span that a motion or
a count made is a range, not a list: `d5000j`, `y5000j` and `dG` allocate
what `dd` and `yy` do. `span.contiguous` says which it is, `span.count`
how many lines.

Not built, and proposed if a plugin needs them:

```lua
function moosub.Cx:set_register(reg: string, text: string, linewise: boolean?)
function moosub.Cx:paste_lines(at: integer, where: "before"|"after", reg: string?): integer, integer
```

`set_register` replaces a register with text, dropping the subtitles it
held, so a `sub_paste` after it finds nothing subtitle-shaped.
`paste_lines` inserts the register's subtitles next to line `at` and
returns the numbers of the first and last new lines (selecting them as
`sub_paste` does), erroring "nothing to paste" when it holds text only
(`cx:register(reg)`'s third result says). Creating lines from the
register's `Arc<SubtitleLine>` is the one operation that cannot be done
through `cx:insert` without losing the line's timing, styles and the
sharing. `field_paste` stays Rust (see the last section).

### Hard case: the OS clipboard (X11, Wayland, Windows)

Today the register is synced by the frontend, not by commands
(`moosub-gui/src/clipboard_sync.rs`): after each turn whose keys may
have yanked, the register is pushed to the OS if it moved
(`egui::Context::copy_text`); on focus-in the OS text is pulled into the
register (read with `arboard`, which egui lacks), unmarked as linewise.
A plugin that sets the register therefore needs no OS API, and cannot
race the sync. The proposal keeps it that way and adds no
`moosub.os_clipboard`:

- X11. A selection is owned by the process, not stored: copied text
  vanishes when moosub exits unless a clipboard manager grabs it, and a
  read asks the current owner, which can block on a hung program.
  Plugins reading it would block the UI thread. The pull on focus is
  where it is read today, once, with arboard's own timeout.
- Wayland. Setting and reading the clipboard need the window's
  focus (an unfocused client cannot read it), so the same
  focus-in pull works and a background plugin could not. egui knows the
  window's display server for the write; arboard's Wayland backend
  would need `wl-data-control`, which is why the reader is optional
  (`SystemClipboard::reader` is an `Option`; "cannot read the clipboard"
  is a warning, not a failure).
- Windows. `OpenClipboard` fails while another program holds it; arboard
  retries briefly. A command must not wait on it, which the one
  pull-on-focus keeps true.
- Headless (`headless.rs`, and the tests). No OS: the register alone, so a
  plugin tested there behaves as it will in the GUI save for the sync.

Consequences for the surface: `cx:register('"')` is the register as of the
last pull or yank; a `linewise` flag does not survive the OS (a pulled
text is never linewise), so `paste_lines` after pulling a copied subtitle
text pastes text, not lines. If a plugin needs "the system clipboard
right now" later, add `cx:pull_clipboard()` as a request the frontend
honours at the end of the turn, not a blocking read; I would not add it
before someone asks.

## 3. Regular expressions

`moosub.regex` already exists (`compile`, `Regex:find`, `find_all`,
`test`, `replace`, `Match`), on `fancy-regex` (the `regex` crate's
syntax plus lookaround and backreferences). Three gaps for the commands
that stay Rust, no new engine:

```lua
function moosub.Regex:replace(text: string, with: string|fun(m: moosub.Match): string, limit: integer?): string, integer
```

`with` may be a function of the match (what `Captures`-based Rust
replacers do for `\n`, case changes, counters); the second result is the
replacement count, which `substitute` needs for "pattern not found" and
its "N substitutions" flash. (Returning it is compatible: today's
callers keep the first.)

```lua
function moosub.regex.search(query: string): moosub.Regex
```

Compiles a search query the way the grid's search does
(`subs_query::compile_query`): case-insensitive unless it has an
upper-case letter (`\c` and `\C` force either, `\V` makes it literal),
and a query that is not a valid regex falls back to a literal match
instead of raising. Without
it, `search_next` in Lua would re-implement that fallback and drift from
`/` and the highlight, which use the Rust one.

```lua
function moosub.MotionCx:search(): {query: string, backward: boolean}
function moosub.Cx:set_search(query: string, backward: boolean?)
```

The editor's search state (`SearchState`), so `n`/`N`, the highlight and a
Lua command agree on the query.

### Hard case: the regex flavour

There are three syntaxes in play, and the surface must say which is which:

| where | engine | lookaround, `\1` | replacement |
|---|---|---|---|
| `:s`, `/` search (Rust) | `regex` crate | no (search falls back to literal, `:s` rejects the pattern) | `\1`, `\g<name>`, `\n` a hand break |
| `moosub.regex` (Lua) | `fancy-regex` | yes | `$1`, `${name}`, `$$` |
| `string.find` and friends | Lua patterns | n/a (own syntax: `%d`, `-`) | `%1` |

- `fancy-regex` is a superset of `regex` for matching, so a pattern that
  works in `:s` works in `moosub.regex`; the converse fails. Moving
  `substitute` to Lua would make `:s` accept more patterns (lookaround),
  never fewer: a widening, no break. Its replacement syntax is the
  breaking part: `:s` keeps `\1`, so the Lua version must translate
  (`\1` to `$1`, `\n` to a hand break, `\g<x>` to `${x}`) before
  calling `replace`. That translation is the one piece of real logic;
  put it in a helper, `moosub.regex.vim_replacement(s: string): string`,
  so a user plugin can use `:s` spelling too.
- Lua patterns stay for plain string work, and the docs should say that a
  command taking a user's pattern uses `moosub.regex`, never
  `string.find`, so users see one flavour.
- Positions: both Lua APIs are bytes, 1-based, inclusive. The Rust side
  of `subs_query` is bytes, 0-based, end-exclusive; the binding converts
  once, in `regex.rs`, as it does for `Match`.
- A pathological pattern: `fancy-regex`'s backtracking limit raises an
  error (documented already); the Rust `regex` cannot blow up. A `:s` in
  Lua must catch it and show it as an argument error, so no half-done
  edit is left (the error undoes the command anyway).

## 4. What moves to Lua, and what it takes

| Rust command | needs | Lua size (est.) |
|---|---|---|
| `relative` (done), `goto_silence` | `moosub.motion`, `MotionCx` | 5-10 lines each |
| `search_next`, `search_previous` | `moosub.motion`, `regex.search`, search state, flash | 25 lines |
| `spellcheck_next/previous` | `moosub.motion`, `cx:problems()` (exists) | 15 lines |
| `sub_delete`, `sub_yank`, `sub_merge` (done) | `moosub.operator`, `Span`, registers | 10-25 lines each |
| `sub_paste`, `sub_paste_text`, `smart_paste` | `paste_lines`, `cx:register` | 15-30 lines |
| `delete_line_or_sub`, `sub_yank_line`, `sub_delete_line`, `join_lines` | `cx:run`, `Span`/selection | 10-20 lines |
| `style_yank`, `style_paste` | `cx:register`, `set_register`, style API (exists) | 15 lines |
| `substitute` | `Regex:replace` with a function, `vim_replacement`, range | 40 lines |
| field motions (`word`, `find`, `inner_quote`, ...) | `moosub.field_motion`, `FieldView` | 10-40 lines each |
| `field_yank`, `field_case_line` | `moosub.field_operator`, `Field` | 10-20 lines |

Example 1, `relative` (the `j`/`k` motion, today `grid_motion.rs`
`Relative`), with the count handled as the Rust does:

```lua
moosub.motion {
  name = "relative",
  description = "move the cursor by N lines",
  args = { { "delta", type = "int" } },
  hidden = true,
  positional_only = true,                     -- `relative -1`
  target = function(cx, args)
    local n = cx:count()                      -- the lines in the document
    if n == 0 then return nil end
    local current = cx:current() or 1
    local to = current + args.delta * (args.count or 1)
    return math.max(1, math.min(n, to))       -- clamp_index
  end,
}
```

Example 2, `sub_yank` (what the editor ships, `commands/operators.lua`),
with the span resolved by the operator machinery:

```lua
moosub.operator {
  name = "sub_yank",
  description = "yank the lines covered by a motion",
  run = function(cx, span, args)
    cx:yank_lines(span, args.register)        -- the span whole, no list
    local n = span.count
    cx:flash(("yanked %d sub%s"):format(n, n == 1 and "" or "s"))
    if cx:mode() == "visual" then cx:normal_mode() end   -- as the Rust does
  end,
}
```

Example 3, `search_next` (the motion, wrapping round). A motion's `cx`
only reads (`count`, `current`, `line`, `viewport`), so it cannot flash
"search hit BOTTOM"; the wrap is left to the caller, or to a flash that
the operator machinery grows later:

```lua
moosub.motion {
  name = "search_next",
  description = "go to the next line matching the search",
  args = { { "--all", action = "store_true" } },
  target = function(cx, args)
    local s = cx:search()
    if s.query == "" then return nil end
    local re = moosub.regex.search(s.query)
    local step = s.backward and -1 or 1
    local n, here = cx:count(), cx:current() or 1
    for k = 1, n - 1 do
      local i = (here - 1 + k * step) % n + 1
      local line = cx:line(i)                 -- Line?, nil past the ends
      if line and (re:test(line.text) or (args.all and re:test(line.note))) then
        return i
      end
    end
    return nil
  end,
}
```

(Which fields `--all` searches is simplified here: the Rust one reads
`SearchOptions` and the line's other fields. A port would share that
through one binding rather than copy it: `cx:find` matches on exact field
values, not a query, so it does not replace it.)

Example 4, `substitute`'s body, to show where the weight is:

```lua
local function run(cx, args)               -- args: pattern, replacement, flags
  local re = moosub.regex.compile(args.pattern, args.flags:find("i") and "i" or nil)
  local with = moosub.regex.vim_replacement(args.replacement)
  local limit = args.flags:find("g") and nil or 1
  local changed = 0
  for _, i in ipairs(cx:selection()) do
    local text, n = re:replace(cx:line(i).text, with, limit)
    if n > 0 then cx:edit(i, { text = text }); changed = changed + n end
  end
  if changed == 0 then moosub.fail("pattern not found: " .. args.pattern) end
end
```

## 5. The hard cases

### Dot-repeat

Nothing to port: there is no `.`. To keep the door open without
promising it, the proposal makes one rule: **a Lua command's whole effect
is a pure function of (the document, the editor state, its arguments and
count)**: no reads of time, randomness or the OS clipboard that is not
the register. The repeat then is "run the same command again with the
same words and count", what `Cx::run_id` already does. Recording the
last change needs a hook in `run` (the top-level dispatch), not in Lua,
and `moosub.operator` and `moosub.motion` specs would be recorded as a
pair (operator word, motion word, count) there. What would break the
rule is `cx:field()` reading a cursor-relative state, and that is fine:
the field's state is the state.

### Undo grouping

Every command, Lua or Rust, runs inside one dispatch, so a Lua command
(or an operator driving `cx:run`) is one undo step; an error undoes
what it changed (existing behaviour, `moosub.command`). Two more cases:

- An operator with a motion: `dj` is one step, because `run_operator`
  dispatches once. A Lua operator gets the same without writing anything.
- A motion never changes the document, so it never makes a step; the
  `MotionCx` split is what enforces it. A Lua motion that wants to
  "also edit" is an operator and says so.
- Typing in a field editor groups per field edit (the dispatch is
  `reopen_field_edit`/commit), not per `Field:replace`: a plugin that
  changes the field through `cx:field()` is in the field's step.

What stays missing is `joins_undo`/nudge grouping (consecutive
nudges as one step); it is a core feature, not a Lua one. When it
lands, the spec gets an optional `joins_undo = true`, which Rust reads
at registration, as the spec's `range` is read now.

### Counts

Covered in section 1: `args.count` stays an `Edit`'s `count`; the two
counts around an operator are merged by Rust; `cx:run_counted` passes
one on. One trap: `args.count` nil is "no count" and not 1, since some
motions differ (`G` with and without a count goes to the end or to
that line). Do not default it in the binding.

### Regex flavour, clipboard on three platforms

Sections 3 and 2.

## 6. What stays Rust, and why

- **The kinds' dispatch**: `run`, `run_operator`, `motion_range`,
  `apply_field_operator`, the undo token and `MAX_DEPTH`. They are why
  Lua commands cannot reach `undo`/`redo`/`dispatch`; moving them gives
  that guarantee away.
- **`TopLevel` commands** (`undo`, `redo`, `cmdline_execute`, tabs,
  `request_quit`, `cquit`, `trust_scripts`, `save_screenshot`,
  `edit_scripts`, `open_include`, `metadata`): they need the whole
  session, which is what `Top` is for and what a plugin must never
  hold. Even `:undo` from inside a Lua command is refused on purpose.
- **Frontend-owned I/O**: the OS clipboard sync, the key map and
  `:set theme`. Lua sees the register and settings; the host performs.
- **Hot paths**: the field motions the editor runs per keystroke
  (`char`, `home`, `end`, `up`, `down`, `word`) and `relative` run on
  every key press and in tight `5000j` loops; Lua's call overhead is
  fine for them but the gain is nil. I would port the rare ones
  (`inner_quote`, `matching_delimiter`, `find`, `till`) first, as the
  case for Lua (user-written text objects) lives there, and keep the
  rest where the tests are.
- **`field_paste`, `cmdline_paste`**: tiny and tied to the field's
  and the command line's buffers; port them only once `cx:field()`
  exists, and the command line has an equivalent (it has none planned).
- **The regex engine** itself, `compile_query` and the highlighter: the
  highlight paints from the same compile as search, in Rust, per frame.
  Lua gets `regex.search` as a handle on it; it does not own it.
- **The `Register` type**: a Rust struct with shared
  `Arc<SubtitleLine>`s. Lua holds no line, only numbers and text.

## Decisions

Answers from the review of this proposal.

1. `Span` has `first`, `last`, `count`, `contiguous`, `doubled` and
   `lines()`. `doubled` came back with `sub_merge`, whose doubled form
   merges the next line whatever the count; `selected` stays dropped,
   `cx:mode()` covers it.
2. `cx:field()` is its own later round. Round 1 is the registration
   (`moosub.motion`, `moosub.operator`), the line motions and operators
   and `cx:run_counted`. In the field round the rare motions
   (`inner_quote`, `around_quote`, `inner_delimited`,
   `around_delimited`, `matching_delimiter`, `find`, `till`) move first;
   the hot ones (`char`, `home`, `end`, `up`, `down`, `word`) stay Rust.
3. `:s` and `/` widen to `fancy-regex`, so both accept lookaround and
   backreferences. `moosub.regex.vim_replacement` translates `\1`,
   `\g<x>` and `\n` for `:s`' replacement syntax.
4. `cx:run_counted(count, name, ...)`, keeping `cx:run`'s signature; a
   nil count stays nil (no count is not 1).
5. `span:lines()` is the sorted index list, since a selection can be
   non-contiguous; `cx:yank_lines(list)` and `cx:delete_lines(list)`
   take it whole, and a delete stays one call.
6. `MotionCx` is its own class with `count`, `line`, `current` and
   `viewport` for now; no writes.
7. `hidden` is a field of every spec: dispatchable, not listed or
   completed, as in Rust.
