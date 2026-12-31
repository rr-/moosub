# moosub Lua API

<!-- Generated from crates/moosub-lua/src (see api.rs); don't edit. After
changing a doc there, run `MOOSUB_BLESS=1 cargo test -p moosub-lua --test
api_docs` to rewrite this file and the stubs in docs/lua/. -->

This is version 8 of the API, for document scripts and plugins. The version counts changes to what document scripts see; plugins' side isn't versioned.

## Contents

- [Introduction](#introduction)
  - [Document scripts](#document-scripts)
  - [Plugins](#plugins)
- [Standard library](#standard-library)
- [Document script hooks](#document-script-hooks)
- [Lines and styles](#lines-and-styles)
- [Tag helpers](#tag-helpers)
- [Colours](#colours)
- [Furigana](#furigana)
- [Outlines](#outlines)
- [Video frames](#video-frames)
- [JSON](#json)
- [INI files](#ini-files)
- [Regular expressions](#regular-expressions)
- [Plugin registration](#plugin-registration)
- [Command context](#command-context)
- [Jobs and processes](#jobs-and-processes)

## Introduction

moosub runs Lua 5.4 in two places:

- **Document scripts**, in a document's `[scripts]` section, travel with
  the file. They turn lines into the events an export writes
  (postprocess functions) and check lines (`lint`). Since the file may
  come from someone else, they run only once you trust them
  (`:trust_scripts`), in a sandbox with no file, process or network
  access, under a time limit.
- **Plugins**, files in `plugins/` under the configuration directory
  (`~/.config/moosub/plugins` on Linux), are your own code. They add
  ex commands and line checkers, and get the standard library (all of it
  but `debug`).

Both see one global table, `moosub`. The sections below list it
function by function; each says whether it is for document scripts,
plugins or both. Times are integers in milliseconds and line numbers
start at 1, as Lua's lists do.

For editor support, point lua-language-server at the generated stubs
with a `.luarc.json` next to your code: `docs/lua/script/moosub.lua` for
document scripts, `docs/lua/plugin/moosub.lua` for plugins (or make one
with `moosub --lua-api-docs=luacats --scope script > moosub.lua`), so it
offers only what that kind of code gets:

```json
{ "workspace.library": ["path/to/docs/lua/script"] }
```

### Document scripts

A document's `[scripts]` section holds Lua that runs once when you trust
the scripts and again after each change to them, defining global
functions. Edit it with `:edit_scripts`.
A document can also take scripts from the files its header includes;
those load first.

**Postprocess functions.** A line names a function in its `postprocess`
field, with optional arguments in Python's literal syntax:
`postprocess: shadowed` or `postprocess: shadowed(dx=4)`. When the
document is exported (or previewed), the function is called with the
line (a `moosub.ScriptLine`) and its arguments (a `moosub.Args` table), and
the events it returns (`moosub.Event` tables) replace the line. Each event
needs only `text`; any other field it leaves out is the line's. This one
draws a shadow under a sign:

```lua
-- A soft shadow under a sign: a dark, blurred copy of the line one
-- layer below it, moved by dx and dy pixels (3 by default).
---@param line moosub.ScriptLine
---@param args moosub.Args
---@return moosub.Event[]
function shadowed(line, args)
  local dx = args.dx or 3
  local dy = args.dy or dx
  local tags, rest = moosub.split_tags(line.text)
  local pos = moosub.tag_args(tags, "pos")
  if not pos then
    error("shadowed needs a \\pos", 0)
  end
  local x, y = tonumber(pos[1]) + dx, tonumber(pos[2]) + dy
  local shadow = moosub.without_tags(tags, "pos", "1c", "blur")
    .. ("\\pos(%g,%g)\\1c&H000000&\\blur4"):format(x, y)
  return {
    {text = "{" .. shadow .. "}" .. rest, layer = line.layer},
    {text = line.text, layer = line.layer + 1},
  }
end
```

A line calling it, as it appears under `[Events]`:

```
0:00:05.000 0:00:08.000 Sign
  en: {\pos(320,40)}Kitchen
  postprocess: shadowed(dx=4)
```

The export then writes two events: the shadow
`{\pos(324,44)\1c&H000000&\blur4}Kitchen` on layer 0 and the line itself
on layer 1. A line without a `\pos` raises the error, so the export keeps
it as written and the editor shows `Script shadowed failed: shadowed
needs a \pos`.

Results are cached by what goes into the call, so a function must give
the same events for the same line and arguments.

**`lint`.** A global function named `lint` checks each line the editor
checks, alongside its own checks and the plugins'. It gets a
`moosub.LintContext` and returns a list of `moosub.Problem` tables, each
marking a span of the line's text by byte position (as `string.find`
returns them) and optionally giving a fix that `:fix` applies:

```lua
-- Flags doubled spaces (the fix is one space) and lines whose style
-- the document doesn't have (no fix: the whole line is marked).
---@param context moosub.LintContext
---@return moosub.Problem[]
function lint(context)
  local line = context.line
  local problems = {}
  local from = 1
  while true do
    local first, last = line.text:find("  +", from)
    if not first then break end
    problems[#problems + 1] =
      {first = first, last = last, message = "doubled space", fix = " "}
    from = last + 1
  end
  if not context.styles[line.style] then
    problems[#problems + 1] =
      {first = 1, last = #line.text, message = "no style " .. line.style}
  end
  return problems
end
```

### Plugins

A plugin is `<config>/plugins/<name>.lua`, or a directory
`<config>/plugins/<name>/` with an `init.lua`, whose `require` finds the
directory's own modules first. Plugins load when the editor starts, in
name order; a plugin that fails to load is reported and the others still
load. Entries whose names start with `.` or `_` are skipped.

A plugin registers ex commands with `moosub.command` and line checkers
with `moosub.lint`. A command's `run` gets `cx` (a `moosub.Cx`, its handle
on the active document) and the words typed after the command. All its
edits are one undo step; an error undoes them all. This one moves the
selected lines in time:

```lua
-- <config>/plugins/nudge.lua: `:nudge 250` moves the selected lines
-- 250 ms later, `:nudge -250` earlier; 100 ms when no number is given.
moosub.command{
  name = "nudge",
  description = "move the selected lines by N ms (default 100)",
  range = true,
  run = function(cx, args)
    local ms = math.tointeger(tonumber(args[1] or "100"))
    if not ms then
      moosub.fail("nudge: not a whole number of ms: " .. args[1])
    end
    local lines = cx:selection()
    for _, i in ipairs(lines) do
      local line = cx:line(i)
      cx:edit(i, {start_time = line.start_time + ms, end_time = line.end_time + ms})
    end
    cx:flash(("nudged %d lines by %d ms"):format(#lines, ms))
  end,
}
```

`:nudge 250` moves the selected lines 250 ms later; `:3,7nudge -40`
moves lines 3 to 7 earlier; `:nudge soon` fails with `nudge: not a whole
number of ms: soon` and changes nothing.

## Standard library

Plugins are the user's own code and get Lua 5.4's standard library except `debug`; their `require` loads Lua modules only, not C ones. Document scripts come from someone else's file, so they run in a sandbox with no `io`, no `require`, no `load` and no `os.execute`. A script's globals are:

- the base functions `assert`, `error`, `ipairs`, `next`, `pairs`, `rawequal`, `rawlen`, `select`, `tonumber`, `tostring`, `type`;
- `pcall`, `xpcall`, `getmetatable`, `setmetatable`, which behave as usual except that a script can't catch the time limit's error, `getmetatable` returns nil for strings and userdata, and `setmetatable` refuses a metatable with a `__gc`;
- the libraries `string`, `table`, `math`, `utf8`, `coroutine`, each the script's own copy (with `coroutine.resume` and `coroutine.close` guarded like `pcall`);
- `unpack`, the same as `table.unpack`;
- `os`, with only `clock`, `time`, `date`, `difftime`;
- `moosub`, described below.

A call into a script stops with the error "still running after 30 s" once it runs past 30 seconds, and all scripts together may allocate 512 MiB. The clock is read between Lua instructions, so one long call into C (a `string.find` that backtracks for minutes) isn't stopped until it returns.

## Document script hooks

A document's `[scripts]` section is Lua that runs once when the scripts are trusted and again after each change to them, defining global functions. The editor calls two kinds of them: postprocess functions, which lines name, and `lint`. See the introduction for a worked example of each.

### `moosub.Postprocess`

*For document scripts, since API 1.*

```lua
---@alias moosub.Postprocess fun(line: moosub.ScriptLine, args: moosub.Args): moosub.Event[]
```

A global function a line names in its `postprocess` field, called when the document is exported or previewed. It gets the line and the call's arguments and returns the events that replace the line: none, one or many. An empty list shows nothing.

A line's `postprocess: shadowed(dx=4)` calls `shadowed(line, {dx = 4})`; a bare `postprocess: shadowed` calls it with an empty table. It runs once per exported language, and results are cached by what went into the call (the line, the arguments and the code the function can reach), so it must return the same events for the same input: no `math.random` without a fixed seed, no `os.time`.

When it raises an error, runs past the time limit or returns something that isn't a list of events, the line shows as written and the editor says `Script <name> failed: <message>`, once per message.

### `moosub.Checker`

*For document scripts and plugins, since API 1.*

```lua
---@alias moosub.Checker fun(context: moosub.LintContext): moosub.Problem[]
```

A line checker: a document script's global `lint`, or a function given to `moosub.lint` by a plugin. The editor calls it for each line it checks, with a context that describes the line and its document, and lists the problems it returns next to its own.

It runs often, after every edit, so keep it fast. One that raises an error finds nothing for that line, and the editor says `Line checker failed: <message>` once per message.

### `moosub.TextChecker`

*For plugins.*

```lua
---@alias moosub.TextChecker fun(text: string, language: string): moosub.Problem[]
```

A text checker: a function given to `moosub.lint_text` by a plugin. It gets a line's text and the language it is checked as, and returns the problems in it.

It runs often, after every edit and keystroke, so keep it fast. One that raises an error finds nothing, and the editor says `Text checker failed: <message>` once per message.

### `moosub.KeyHandler`

*For plugins.*

```lua
---@alias moosub.KeyHandler fun(press: moosub.KeyPress)
```

A key handler: a function given to `moosub.on("key", ...)` by a plugin. The editor calls it after every finished key chord, so keep it fast. One that raises an error is told about as `Key handler failed: <message>`, once per message.

### `moosub.Args`

*For document scripts, since API 1.*

A postprocess call's arguments, as one table: positional ones from 1, named ones by name. `f(1.5, "a", dy=7)` gives `{1.5, "a", dy = 7}`. The call uses Python's literal syntax, so older script files keep working: numbers, strings in either quote, `True`, `False`, `None` (or `true`, `false`, `nil`), and lists or tuples of these, which become tables. `None` becomes nil, so a named argument given as `None` reads as absent.

| field | type | |
|---|---|---|
| `[string|integer]` | `any` | An argument: positional ones from 1, named ones by name. |

### `moosub.LintContext`

*For document scripts and plugins, since API 1.*

What a line checker gets: the line, where it is, and its document. Within one pass over a document the same table serves every line, with the line's fields changed: don't keep it, or its views, past the call.

| field | type | |
|---|---|---|
| `line` | `moosub.Line` | The line being checked. |
| `index` | `integer` | Its number, from 1. |
| `language` | `string` | The language being checked. |
| `lines` | `moosub.Line[]` | Every line of the document, read-only, from 1 (`#lines`, `lines[i]`, `ipairs`). |
| `script_info` | `table<string, string>` | The document's `[Script Info]`, key to value. |
| `styles` | `table<string, moosub.Style>` | The styles lines can use, by name: the document's own, and its includes' it lacks (only its own while an include can't be read). |
| `scene_changes_ms` | `integer[]` | The video's scene changes, in ms, sorted; empty without a video. |
| `frame_times_ms` | `integer[]` | When each video frame starts, in ms, sorted; empty without a video. |
| `soft_broken` | `fun(): string?` | The line's text as autobreak would break it to fit the room between the margins, with a literal backslash and `n` for each soft break; nil when the line needs none, or when no measurer is loaded (no fonts). Only a plugin's checker has it. (plugins only) |

### `moosub.Problem`

*For document scripts and plugins, since API 1.*

A problem a checker found, as a table: the span of the line's text it is about, why, and optionally the text that should replace the span. Spans are byte positions as `string.find` returns them, so `first, last = text:find(...)` fits as is. Positions past the text are clamped to it.

| field | type | |
|---|---|---|
| `first` | `integer` | Where the span starts: a byte position, from 1. |
| `last` | `integer` | Where it ends: the position of its last byte, inclusive. `last = first - 1` is an empty span at `first`. |
| `message` | `string` | What is wrong, shown to the user. |
| `fix` | `string?` | What the span should be instead, when that is safe to apply without looking (`:fix` applies it). |

### `moosub.DocumentProblem`

*For plugins.*

A problem `cx:problems()` found: a `moosub.Problem` and the line it is on.

| field | type | |
|---|---|---|
| `line` | `integer` | The line, from 1. |
| `first` | `integer` | Where the span starts in the line's text: a byte position, from 1. |
| `last` | `integer` | Where it ends: the position of its last byte, inclusive. |
| `message` | `string` | What is wrong. |
| `fix` | `string?` | What the span should be instead, if that is safe to apply without looking. |

## Lines and styles

Lines have the field names Aegisub's Lua gives them. Times are integers in milliseconds from the start of the video, and a table that sets a time or another integer field must hold a Lua integer: `x / 2` is a float, refused even when whole, so write `x // 2` or `math.floor(x / 2)`. Text is UTF-8, with ASS override tags and `\N` line breaks as written in the file. A line is read field by field as a script asks, never copied whole into a table.

### `moosub.ScriptLine`

*For document scripts, since API 1.*

The line a postprocess function is called with, read-only. `text` is the line's text in the language being exported. It is valid only during the call: copy the values a script wants to keep.

| field | type | |
|---|---|---|
| `text` | `string` | The text in the language being exported. |
| `start_time` | `integer` | When it starts, in ms. |
| `end_time` | `integer` | When it ends, in ms. |
| `style` | `string` | Its style's name. |
| `actor` | `string` | Its actor (speaker) name; `""` when none. |
| `layer` | `integer` | Its layer: higher layers draw on top. |
| `margin_l` | `integer` | Its left margin in pixels; 0 means the style's. |
| `margin_r` | `integer` | Its right margin in pixels; 0 means the style's. |
| `margin_v` | `integer` | Its vertical margin in pixels; 0 means the style's. |
| `effect` | `string` | Its ASS `Effect` field; `""` when none. |
| `language` | `string` | The language being exported, as the document's `Languages` name it: `"en"`, `"pl"`. |
| `info` | `table<string, string>` | The document's `[Script Info]`, key to value, as written. |
| `style_info` | `moosub.Style?` | The line's style; nil when the document has no style of that name. |
| `play_res` | `moosub.PlayRes` | The script's resolution, `PlayResX` and `PlayResY` (384 by 288 when the document doesn't say). |
| `video` | `string?` | The document's video file, as its `Video File` header names it and resolved against the document's folder; nil when it names none. |
| `video_crop` | `moosub.Crop?` | The picture in the video, from the `Video Crop` header (its includes' counted); nil when there's none or it isn't `W:H:X:Y`. |

#### `moosub.ScriptLine:with`

*For document scripts, since API 2.*

```lua
function moosub.ScriptLine:with(fields: moosub.LineEdit): moosub.ScriptLine
```

A copy of the line with the fields `fields` names replaced,
as Python's `dataclasses.replace(line, ...)`: for handing
another function the line with, say, another text.

Only the fields an event has can be replaced; the copy
keeps the line's `language`, `info`, `style_info`,
`play_res`, `video` and `video_crop`, and stays valid
after the call. `style_info` stays the original line's
even when `style` is replaced, as in Python.

**Parameters**

- `fields` (`moosub.LineEdit`): The fields to replace, by name.

**Returns**

- `line` (`moosub.ScriptLine`): The copy.

**Errors**: When `fields` names a field events don't have, or gives one a value of the wrong type (a float in an integer field, `1000.0` included).

**Example**

```lua
local _, rest = moosub.split_tags(line.text)
local bare = line:with{text = rest}
```

### `moosub.Event`

*For document scripts, since API 1.*

One line a postprocess function returns, as a table. Only `text` is needed: a field left out takes the value of the line the function was called with, so `{text = "x"}` is the line with another text. A field events don't have (such as `note`) is an error, and so is a float in an integer field (`1000.0` included).

| field | type | |
|---|---|---|
| `text` | `string` | The event's text, with any override tags. |
| `start_time` | `integer?` | When it starts, in ms. |
| `end_time` | `integer?` | When it ends, in ms. |
| `style` | `string?` | Its style's name. |
| `actor` | `string?` | Its actor name. |
| `layer` | `integer?` | Its layer. |
| `margin_l` | `integer?` | Its left margin in pixels. |
| `margin_r` | `integer?` | Its right margin in pixels. |
| `margin_v` | `integer?` | Its vertical margin in pixels. |
| `effect` | `string?` | Its ASS `Effect` field. |

### `moosub.Line`

*For document scripts and plugins, since API 1.*

A line of the document, read-only: what `cx:line(i)` and `context.lines[i]` give. It keeps the line as it was when read; editing the document afterwards doesn't change it. Unlike `moosub.ScriptLine`, `text` is the line's text in the language being edited.

| field | type | |
|---|---|---|
| `text` | `string` | Its text. |
| `start_time` | `integer` | When it starts, in ms. |
| `end_time` | `integer` | When it ends, in ms. |
| `style` | `string` | Its style's name. |
| `actor` | `string` | Its actor name; `""` when none. |
| `layer` | `integer` | Its layer. |
| `margin_l` | `integer` | Its left margin in pixels; 0 means the style's. |
| `margin_r` | `integer` | Its right margin in pixels; 0 means the style's. |
| `margin_v` | `integer` | Its vertical margin in pixels; 0 means the style's. |
| `effect` | `string` | Its ASS `Effect` field. |
| `postprocess` | `string` | The postprocess call it names, as written: `"f(dy=7)"`; `""` when none. |
| `note` | `string` | Its translator's note; `""` when none. |
| `comment` | `boolean` | Whether it's a comment rather than dialogue. |
| `kind` | `string` | Its event type, as the file writes it: `"Dialogue"`, `"Comment"`, or another type kept as it was. |
| `texts` | `table<string, string>` | Its text in each language of a multilingual document, by language, without the empty ones: the language edited and the others alike (`text` is the one edited). Empty in a single-language document. (plugins only) |
| `neutral` | `string` | Its text for every language without its own; `""` when none. (plugins only) |
| `own_note` | `string` | Its translator's note itself. `note` is what the side column shows, which is the note only while it shows the notes (always in a single-language document); this is the note whatever it shows. `""` when none. (plugins only) |

### `moosub.LineFields`

*For plugins.*

The fields `cx:edit` and `cx:insert` set, as a table: any of `moosub.Line`'s. A name lines don't have, or a value of the wrong type, is an error; a float in an integer field (`1000.0` included) is the wrong type.

| field | type | |
|---|---|---|
| `text` | `string?` | Its text. |
| `start_time` | `integer?` | When it starts, in ms. |
| `end_time` | `integer?` | When it ends, in ms. |
| `style` | `string?` | Its style's name. |
| `actor` | `string?` | Its actor name. |
| `layer` | `integer?` | Its layer. |
| `margin_l` | `integer?` | Its left margin in pixels. |
| `margin_r` | `integer?` | Its right margin in pixels. |
| `margin_v` | `integer?` | Its vertical margin in pixels. |
| `effect` | `string?` | Its ASS `Effect` field. |
| `postprocess` | `string?` | The postprocess call it names. |
| `note` | `string?` | Its translator's note. |
| `comment` | `boolean?` | Whether it's a comment rather than dialogue. |
| `kind` | `string?` | Its event type: `"Dialogue"`, `"Comment"`, or another. |
| `texts` | `table<string, string>?` | Languages' texts to set, by language: a language not named keeps its text and `""` removes one. An error in a single-language document, and with `text` or `note`. |
| `neutral` | `string?` | Its text for every language without its own. |
| `own_note` | `string?` | Its translator's note itself; see `moosub.Line`. An error with `note`. |

### `moosub.Style`

*For document scripts and plugins, since API 1.*

A style of the document's `[V4+ Styles]`, as a table of its fields. Colours are ASS colour strings as written (`"&H00FFFFFF"`, alpha then blue, green, red).

| field | type | |
|---|---|---|
| `name` | `string` | Its name. |
| `font_name` | `string` | Its font family. |
| `font_size` | `number` | Its font size. |
| `primary_colour` | `string` | The fill colour (`\1c`). |
| `secondary_colour` | `string` | The karaoke colour (`\2c`). |
| `outline_colour` | `string` | The border colour (`\3c`). |
| `back_colour` | `string` | The shadow colour (`\4c`). |
| `bold` | `boolean` | Bold. |
| `italic` | `boolean` | Italic. |
| `underline` | `boolean` | Underlined. |
| `strike_out` | `boolean` | Struck out. |
| `scale_x` | `number` | Horizontal scale, in percent. |
| `scale_y` | `number` | Vertical scale, in percent. |
| `spacing` | `number` | Extra space between letters, in pixels. |
| `angle` | `number` | Rotation about the z axis, in degrees. |
| `outline` | `number` | Border width, in pixels. |
| `shadow` | `number` | Shadow distance, in pixels. |
| `border_style` | `integer` | 1 for a border and shadow, 3 for an opaque box. |
| `alignment` | `integer` | Numpad alignment, 1 to 9 (`\an`). |
| `margin_l` | `integer` | Left margin, in pixels. |
| `margin_r` | `integer` | Right margin, in pixels. |
| `margin_v` | `integer` | Vertical margin, in pixels. |
| `encoding` | `integer` | The font's character set, as ASS numbers it. |

### `moosub.PlayRes`

*For document scripts, since API 1.*

The script's resolution: the coordinates `\pos` and the margins are in.

| field | type | |
|---|---|---|
| `x` | `integer` | `PlayResX`. |
| `y` | `integer` | `PlayResY`. |

### `moosub.Crop`

*For document scripts, since API 2.*

A rectangle of the video file, in its pixels: the part `Video Crop: W:H:X:Y` says is the picture.

| field | type | |
|---|---|---|
| `x` | `integer` | Its left edge. |
| `y` | `integer` | Its top edge. |
| `width` | `integer` | Its width. |
| `height` | `integer` | Its height. |

### `moosub.LineEdit`

*For document scripts, since API 2.*

The fields `line:with` replaces, as a table: any of an event's.

| field | type | |
|---|---|---|
| `text` | `string?` | The text. |
| `start_time` | `integer?` | When it starts, in ms. |
| `end_time` | `integer?` | When it ends, in ms. |
| `style` | `string?` | Its style's name. |
| `actor` | `string?` | Its actor name. |
| `layer` | `integer?` | Its layer. |
| `margin_l` | `integer?` | Its left margin in pixels. |
| `margin_r` | `integer?` | Its right margin in pixels. |
| `margin_v` | `integer?` | Its vertical margin in pixels. |
| `effect` | `string?` | Its ASS `Effect` field. |

## Tag helpers

Functions on a line's leading override block, the `{...}` at the start of its text, for scripts and plugins alike. They read and write the block's contents as a string, without the braces.

### `moosub.split_tags`

*For document scripts and plugins, since API 1.*

```lua
function moosub.split_tags(text: string): string, string
```

Splits a text into its leading override block's contents and the
text after the block.

Only a block at the very start counts: in `Hi {\i1}there` there
is none, and the whole text is the rest. Only the first block is
split off; a second one right after it stays in the rest.

**Parameters**

- `text` (`string`): The text to split, usually `line.text`.

**Returns**

- `tags` (`string`): The contents of the leading `{...}`, without the braces; `""` when the text doesn't start with one.
- `rest` (`string`): The text after the block; all of `text` when there is none.

**Errors**: When `text` is neither a string nor a number (a number is taken as its decimal text).

**Example**

```lua
local tags, rest = moosub.split_tags("{\\pos(320,40)\\blur3}Hi")
-- tags == "\\pos(320,40)\\blur3", rest == "Hi"
```

### `moosub.tag_args`

*For document scripts and plugins, since API 1.*

```lua
function moosub.tag_args(tags: string, name: string): string[]?
```

The arguments of the last `\name` tag in an override block.

A tag with parentheses gives its comma-separated arguments,
trimmed: `{"320", "40"}` for `\pos(320,40)`. A tag without them
gives its value as the one argument: `{"8"}` for `\an8`,
`{"Arial"}` for `\fnArial`. The arguments stay strings; convert
them with `tonumber`. When the tag appears more than once, the
last one wins, as it does in libass.

**Parameters**

- `tags` (`string`): An override block's contents, as `moosub.split_tags` returns them.
- `name` (`string`): The tag's name without the backslash: `"pos"`, `"an"`, `"1c"`.

**Returns**

- `args` (`string[]?`): The arguments, from 1; nil when the tag isn't there.

**Errors**: When `tags` or `name` is neither a string nor a number.

**Example**

```lua
local tags = moosub.split_tags(line.text)
local pos = moosub.tag_args(tags, "pos")
if pos then
  local x, y = tonumber(pos[1]), tonumber(pos[2])
end
```

### `moosub.without_tags`

*For document scripts and plugins, since API 1.*

```lua
function moosub.without_tags(tags: string, ...: string): string
```

An override block's contents without every tag of the given
names.

Each name drops all of its tags, with their arguments:
`moosub.without_tags("\\pos(1,2)\\blur3", "pos")` is `"\\blur3"`.
Names that aren't there are ignored.

**Parameters**

- `tags` (`string`): An override block's contents.
- `...` (`string`): The names of the tags to drop, without the backslash.

**Returns**

- `tags` (`string`): What is left of `tags`.

**Errors**: When `tags` or a name is neither a string nor a number.

**Example**

```lua
local tags, rest = moosub.split_tags(line.text)
-- the same line, moved by the caller: drop its own position
local text = "{" .. moosub.without_tags(tags, "pos", "move") .. "}" .. rest
```

### `moosub.shift_times`

*For document scripts and plugins, since API 1.*

```lua
function moosub.shift_times(tags: string, offset: integer, duration: integer): string
```

An override block's contents fixed for an event cut out of the
line, starting `offset` ms after the line's start.

A script that splits a line into several events in time (one
per frame, say) needs each piece's tags to pick up where the
line was at that moment. `\t` times move back by `offset`: a
transform already over becomes its end state, and one under
way keeps a start before the event, which libass follows. A
`\fad` becomes the `\fade` that keeps the line's fade at that
point.

**Parameters**

- `tags` (`string`): An override block's contents.
- `offset` (`integer`): Where the event starts, in ms after the line's start.
- `duration` (`integer`): The whole line's duration, in ms.

**Returns**

- `tags` (`string`): The tags for the event.

**Errors**: When `offset` or `duration` isn't an integer (a float such as `1.5` is refused too).

**Example**

```lua
local tags, rest = moosub.split_tags(line.text)
local length = line.end_time - line.start_time
local events = {}
for offset = 0, length - 1, 1000 do
  events[#events + 1] = {
    text = "{" .. moosub.shift_times(tags, offset, length) .. "}" .. rest,
    start_time = line.start_time + offset,
    end_time = math.min(line.start_time + offset + 1000, line.end_time),
  }
end
return events
```

## Colours

ASS colours to and from red, green and blue. ASS writes a colour as `&HBBGGRR&`: hexadecimal blue, green and red, and in a style an alpha byte before them (`&H00FFFFFF`).

### `moosub.color.parse`

*For document scripts and plugins, since API 2.*

```lua
function moosub.color.parse(color: string): integer, integer, integer
```

The red, green and blue of an ASS colour.

The `&`s around it and the `H` before it are optional, and only
its last six hexadecimal digits count, so a style's colour
with its alpha byte (`&H80FFFFFF`) reads as its colour alone.

**Parameters**

- `color` (`string`): The colour as ASS writes it: `"&H0000FF&"`, `"&H00FFFFFF"`.

**Returns**

- `r` (`integer`): Red, 0 to 255.
- `g` (`integer`): Green, 0 to 255.
- `b` (`integer`): Blue, 0 to 255.

**Errors**: When `color` isn't hexadecimal digits once the `&`s and the `H` are taken off.

**Example**

```lua
local r, g, b = moosub.color.parse("&H0080FF&")
-- r == 255, g == 128, b == 0
```

### `moosub.color.format`

*For document scripts and plugins, since API 2.*

```lua
function moosub.color.format(r: number, g: number, b: number): string
```

An ASS colour, `&HBBGGRR&`, from red, green and blue.

Each is rounded to the nearest integer, a half to the even one
(as Python's `round`), and clamped to 0 to 255, so the means and
blends a script computes can go in as they are.

**Parameters**

- `r` (`number`): Red.
- `g` (`number`): Green.
- `b` (`number`): Blue.

**Returns**

- `color` (`string`): The colour, with upper-case digits: `"&H0080FF&"`.

**Errors**: When a channel is NaN or not a number.

**Example**

```lua
moosub.color.format(255, 127.5, -3) -- "&H0080FF&"
```

## Furigana

Readings for the kanji of Japanese text, to lay ruby out above it. They come from the same dictionary and algorithm the grid's furigana strip uses (UniDic, through a MeCab-compatible analyzer), so a script's ruby reads as the editor's. The dictionary is downloaded by turning the `furigana` setting on; until it is there, and in a build without furigana, `moosub.furigana` returns nil.

### `moosub.furigana`

*For document scripts and plugins, since API 3.*

```lua
function moosub.furigana(text: string): moosub.Ruby[]?
```

The readings of a text's kanji, in order.

One entry per word that has a reading, without its okurigana:
食べる gives `た` over 食 alone. `start` and `last` are byte
positions of `text`, 1-based and inclusive, as `string.sub`
takes them. Words the dictionary does not know get none, and a
text without kanji gives an empty table.

**Parameters**

- `text` (`string`): The text to read, such as a line's text without its tags.

**Returns**

- `rubies` (`moosub.Ruby[]?`): The readings in hiragana; nil when the dictionary is not available.

**Errors**: When `text` is neither a string nor a number.

**Example**

```lua
local rubies = moosub.furigana("食べる")
-- rubies[1] == { start = 1, last = 3, reading = "た" }
if rubies then
  for _, ruby in ipairs(rubies) do
    print(("食べる"):sub(ruby.start, ruby.last), ruby.reading)
  end
end
```

### `moosub.Ruby`

*For document scripts and plugins, since API 3.*

A reading over a stretch of text: `reading` goes above `text:sub(start, last)`.

| field | type | |
|---|---|---|
| `start` | `integer` | The first byte of the stretch, 1-based. |
| `last` | `integer` | The last byte of the stretch, inclusive. |
| `reading` | `string` | The reading, in hiragana. |

## Outlines

Text as outlines, for scripts that bend letters: lay a line out with `moosub.text_outline`, move its points with `outline:warped` and draw the result as an ASS drawing with `outline:drawing`, all three in Rust. An outline is immutable: every method returns a new one. Points are in script pixels from the top left of the text's layout box.

### `moosub.text_outline`

*For document scripts and plugins, since API 3.*

```lua
function moosub.text_outline(text: string, family: string, size: number, opts: moosub.OutlineOpts?): moosub.Outline
```

`text` (`\N` or a newline breaking lines, as a line's text holds
them, `\h` hard spaces, no override tags) in the font `family`
at `size`, as an outline in script pixels from the top left of
its layout box, laid out the way libass lays it out closely
enough for a sign: the font's advances and pair kerning, sized
like libass sizes it. No segment is longer than about
`opts.step` pixels, so a warp can bend every edge.

The font is looked for in the `fonts_dir` setting's directory,
then among the installed ones.

**Parameters**

- `text` (`string`): The text, without override tags.
- `family` (`string`): The font's family name, as a style's `Fontname`.
- `size` (`number`): The size, as a style's `Fontsize`.
- `opts` (`moosub.OutlineOpts?`): The style and precision.

**Returns**

- `outline` (`moosub.Outline`): The outline.

**Errors**: When no font of the family is found, or `opts` has an unknown key or an `align` other than the three.

**Example**

```lua
local outline = moosub.text_outline("Tears", "Arial", 32, {bold = true})
local left, top, right, bottom = outline:bounds()
```

### `moosub.outline_from`

*For document scripts and plugins, since API 3.*

```lua
function moosub.outline_from(contours: number[][], width: number?, height: number?): moosub.Outline
```

An outline from flat `{x1, y1, x2, y2, ...}` lists, one a
contour: the inverse of `outline:contours()`.

**Parameters**

- `contours` (`number[][]`): The contours.
- `width` (`number?`): The layout box's width; the rightmost x (at least 0) when left out.
- `height` (`number?`): The layout box's height; the bottommost y (at least 0) when left out.

**Returns**

- `outline` (`moosub.Outline`): The outline.

**Errors**: When a contour has an odd count of numbers.

### `moosub.OutlineOpts`

*For document scripts and plugins, since API 3.*

How `moosub.text_outline` lays text out, as Python's keyword arguments. Unknown keys are an error.

| field | type | |
|---|---|---|
| `bold` | `boolean?` | Bold letters (false). |
| `italic` | `boolean?` | Italic letters (false). |
| `scale_x` | `number?` | Horizontal scale in percent (100). |
| `scale_y` | `number?` | Vertical scale in percent (100). |
| `spacing` | `number?` | Extra pixels between letters (0). |
| `align` | `string?` | `"left"`, `"center"` (the default) or `"right"`: how lines of several widths line up. |
| `step` | `number?` | The longest segment in pixels (1). |
| `tolerance` | `number?` | Points straying less than this from a straight line are dropped (0 keeps them all). |
| `keep_specks` | `boolean?` | Leave contours too small to simplify as they are (true). |

### `moosub.DrawingOpts`

*For document scripts and plugins, since API 3.*

Where `outline:drawing` puts the points and how it writes them.

| field | type | |
|---|---|---|
| `dx` | `number?` | Added to every x (0). |
| `dy` | `number?` | Added to every y (0). |
| `precision` | `integer?` | Decimals a coordinate (2, at most 17). |

### `moosub.Wave`

*For document scripts and plugins, since API 3.*

One wave of a warp: `amp * sin(kx*X + ky*Y + w*t + phase)` added to the point's `axis`, X and Y being what the field's `frame` says. Missing numbers are 0.

| field | type | |
|---|---|---|
| `axis` | `string` | `"x"` or `"y"`: the coordinate the wave moves. |
| `amp` | `number?` | How far it moves points, in pixels. |
| `kx` | `number?` | Radians a pixel along X. |
| `ky` | `number?` | Radians a pixel along Y. |
| `w` | `number?` | Radians a millisecond of `t`. |
| `phase` | `number?` | Radians added to the angle. |

### `moosub.WarpField`

*For document scripts and plugins, since API 3.*

A displacement field for `outline:warped`. For each point p, with `r = p - origin`, the moved point is `p + stretch * r + push + normal * n` (n the point's unit normal, out of the fill), plus each of `waves`. Pairs are `{x, y}`; missing terms are 0 and unknown keys an error.

| field | type | |
|---|---|---|
| `origin` | `number[]?` | `{x, y}`: the point `r` is measured from. |
| `stretch` | `number[]?` | `{x, y}`: how much of `r` is added, per axis. |
| `push` | `number[]?` | `{x, y}`: added to every point. |
| `normal` | `number?` | Pixels every point moves along its normal. |
| `frame` | `string?` | What a wave reads as X, Y: `"relative"` (the default) is `r`; `"absolute"` is `offset + p`. |
| `offset` | `number[]?` | `{x, y}`: where the outline is placed (its `\pos`), for the absolute frame. |
| `waves` | `moosub.Wave[]?` | The waves, added in order. |

### `moosub.Outline`

*For document scripts and plugins, since API 3.*

Text as closed polylines, kept in Rust. Methods return new outlines; `contours` copies the points into Lua when a script needs them one by one.

| field | type | |
|---|---|---|
| `width` | `number` | The layout box's width in pixels: the widest line's advance. |
| `height` | `number` | The layout box's height in pixels: the lines' heights. |
| `count` | `integer` | How many points there are, over all contours. |

#### `moosub.Outline:bounds`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:bounds(): number, number, number, number
```

The smallest box around the points; all 0 without points.

**Returns**

- `left` (`number`): The leftmost x.
- `top` (`number`): The topmost y.
- `right` (`number`): The rightmost x.
- `bottom` (`number`): The bottommost y.

#### `moosub.Outline:centroid`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:centroid(): number, number
```

The mean of the points (`water_in`'s centre); 0, 0
without points.

**Returns**

- `x` (`number`): The mean x.
- `y` (`number`): The mean y.

#### `moosub.Outline:scaled`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:scaled(sx: number, sy: number?): moosub.Outline
```

The outline scaled from the origin, its box too: the
squeeze libass gives drawings on a video of another shape
than the script's.

**Parameters**

- `sx` (`number`): The factor for x.
- `sy` (`number?`): The factor for y; `sx` when left out.

**Returns**

- `outline` (`moosub.Outline`): The scaled outline.

**Example**

```lua
local narrow = outline:scaled(0.75, 1)
```

#### `moosub.Outline:translated`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:translated(dx: number, dy: number): moosub.Outline
```

The outline moved by `dx`, `dy`; its box keeps its size.

**Parameters**

- `dx` (`number`): Pixels to the right.
- `dy` (`number`): Pixels down.

**Returns**

- `outline` (`moosub.Outline`): The moved outline.

#### `moosub.Outline:contours`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:contours(): number[][]
```

The points copied into Lua, a flat `{x1, y1, x2, y2, ...}`
list a contour: for a script that moves points in a way no
warp field covers. `moosub.outline_from` turns the lists
back into an outline.

**Returns**

- `contours` (`number[][]`): The contours.

#### `moosub.Outline:drawing`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:drawing(opts: moosub.DrawingOpts?): string
```

The outline as ASS drawing commands, for an event's text
after `\p1`: `m x y l x y x y ...` a contour, contours of
fewer than 3 points left out. Formatted in Rust, as
Python's `drawing`.

**Parameters**

- `opts` (`moosub.DrawingOpts?`): An offset for every point, and the decimals.

**Returns**

- `drawing` (`string`): The drawing.

**Errors**: When `opts` has a key other than `dx`, `dy` and `precision`, or a precision past 17.

**Example**

```lua
local text = '{\\an7\\pos(10,20)\\p1}' .. outline:drawing()
```

#### `moosub.Outline:warped`

*For document scripts and plugins, since API 3.*

```lua
function moosub.Outline:warped(field: moosub.WarpField, t: number?): moosub.Outline
```

The outline with every point moved by the field `field` at
`t` ms, the loop run in Rust. Normals, when the field has
a `normal` term, are found once per outline and kept.

**Parameters**

- `field` (`moosub.WarpField`): The displacement field.
- `t` (`number?`): The time the waves' `w` multiplies, in ms; 0 when left out.

**Returns**

- `outline` (`moosub.Outline`): The moved outline.

**Errors**: When `field` or a wave has an unknown key, or a `frame` or `axis` that isn't one of the names above.

**Example**

```lua
local k = 2 * math.pi / 60
local bent = outline:warped({
  frame = "absolute", offset = {left, top},
  waves = {{axis = "y", amp = 4, kx = k, w = 2 * math.pi / 700}},
}, t)
```

## Video frames

The document's video, raw, for scripts that read burned-in text off it: `moosub.video_frames` decodes a span (cut, scaled, RGB) and keeps it in memory, shared with every other runner, and on disk under the cache dir. The pixels stay in Rust: a script asks a whole frame at a time for counts, masks, mean colours, fades and shifts. Frames and pixels count from 1 in what a script passes; a colour is a `{r, g, b}` list of 0 to 255.

### `moosub.video_frames`

*For document scripts, since API 5.*

```lua
function moosub.video_frames(line: moosub.ScriptLine, opts: moosub.FramesOpts?): moosub.Frames
```

The frames of the document's video shown from `start` to `end`,
cut to `crop` and scaled to `size`, decoded as Python's
`video_frames` decodes them (ffmpeg's `scale`, fast bilinear,
the TV range), and kept for the next call.

**Parameters**

- `line` (`moosub.ScriptLine`): The line whose span and video to read.
- `opts` (`moosub.FramesOpts?`): Another span, crop, size or matrix.

**Returns**

- `frames` (`moosub.Frames`): The frames.

**Errors**: When the document has no video, it can't be decoded, an option is out of range, or the time limit runs out while decoding.

**Example**

```lua
local frames = moosub.video_frames(line, {size = {480, 270}})
local means = frames:brightness()
```

### `moosub.FramesOpts`

*For document scripts, since API 5.*

Which frames `moosub.video_frames` reads, and how.

| field | type | |
|---|---|---|
| `start` | `integer?` | The first time, in ms (the line's start). |
| `end` | `integer?` | The end, in ms, exclusive (the line's end). |
| `crop` | `integer[]?` | `{x, y, width, height}` in the video's pixels, cut first (the `Video Crop` header's). |
| `size` | `integer[]?` | `{width, height}` to scale to (the video's own size). |
| `matrix` | `string?` | The YCbCr matrix, as ffmpeg names it (`"bt709"`). |

### `moosub.NearOpts`

*For document scripts, since API 5.*

Which pixels and frames `frames:near_counts` counts.

| field | type | |
|---|---|---|
| `step` | `integer?` | Every `step`th row and column only (1). |
| `frames` | `integer[]?` | These frames only, in this order (all). |

### `moosub.NearStatsOpts`

*For document scripts, since API 7.*

Which percentiles and frames `frames:near_stats` reports, and when a frame has too few pixels to.

| field | type | |
|---|---|---|
| `low` | `number?` | The low percentile of `left` and `top`, 0 to 100 (1). |
| `high` | `number?` | The high percentile of `right` and `bottom` (99). |
| `min` | `integer?` | Frames with fewer pixels get only their `count` (1). |
| `frames` | `integer[]?` | These frames only, in this order (all). |

### `moosub.NearStat`

*For document scripts, since API 7.*

What `frames:near_stats` found in one frame.

| field | type | |
|---|---|---|
| `count` | `integer` | How many pixels are near the colour. |
| `left` | `number?` | The columns' low percentile, as `Mask:bbox`'s `left` (nil below `min` pixels). |
| `top` | `number?` | The rows' low percentile. |
| `right` | `number?` | The columns' high percentile. |
| `bottom` | `number?` | The rows' high percentile. |
| `r` | `number?` | The pixels' mean red, as `mean_color_at`'s (nil below `min` pixels). |
| `g` | `number?` | Their mean green. |
| `b` | `number?` | Their mean blue. |

### `moosub.Frames`

*For document scripts, since API 5.*

A span of decoded frames, RGB, kept in Rust.

| field | type | |
|---|---|---|
| `count` | `integer` | How many frames. |
| `width` | `integer` | Their width in pixels. |
| `height` | `integer` | Their height in pixels. |
| `times` | `integer[]` | When each is shown, in ms from the video's start (a new list each time it's read). |

#### `moosub.Frames:near_counts`

*For document scripts, since API 5.*

```lua
function moosub.Frames:near_counts(rgb: integer[], tolerance: integer, opts: moosub.NearOpts?): integer[]
```

How many pixels of each frame are near `rgb`: within
`tolerance` in every channel, the bounds clamped to 0
and 255.

**Parameters**

- `rgb` (`integer[]`): The colour.
- `tolerance` (`integer`): How far each channel may be from it.
- `opts` (`moosub.NearOpts?`): Which pixels and frames.

**Returns**

- `counts` (`integer[]`): A count a frame, in the order asked.

**Example**

```lua
local rough = frames:near_counts({255, 255, 255}, 48, {step = 2})
```

#### `moosub.Frames:near_stats`

*For document scripts, since API 7.*

```lua
function moosub.Frames:near_stats(rgb: integer[], tolerance: integer, opts: moosub.NearStatsOpts?): moosub.NearStat[]
```

What `mask`, `Mask:count`, `Mask:bbox` and
`mean_color_at` tell of each frame's pixels near
`rgb`, in one pass: for a script that reads every
frame's mask, an order of magnitude quicker.

**Parameters**

- `rgb` (`integer[]`): The colour.
- `tolerance` (`integer`): How far each channel may be from it.
- `opts` (`moosub.NearStatsOpts?`): Which percentiles and frames.

**Returns**

- `stats` (`moosub.NearStat[]`): A table a frame, in the order asked.

**Example**

```lua
local stats = frames:near_stats({255, 255, 255}, 48, {min = 50})
```

#### `moosub.Frames:mask`

*For document scripts, since API 5.*

```lua
function moosub.Frames:mask(i: integer, rgb: integer[], tolerance: integer): moosub.Mask
```

The pixels of frame `i` near `rgb`, as `near_counts`
counts them.

**Parameters**

- `i` (`integer`): The frame, from 1.
- `rgb` (`integer[]`): The colour.
- `tolerance` (`integer`): How far each channel may be from it.

**Returns**

- `mask` (`moosub.Mask`): The pixels.

#### `moosub.Frames:brightness`

*For document scripts, since API 5.*

```lua
function moosub.Frames:brightness(opts: table?): number[]
```

Each frame's mean value, over every channel or over
one.

**Parameters**

- `opts` (`table?`): `{channel = "r"}`, `"g"` or `"b"` for one channel.

**Returns**

- `means` (`number[]`): A mean a frame, 0 to 255.

#### `moosub.Frames:mean_colors`

*For document scripts, since API 5.*

```lua
function moosub.Frames:mean_colors(mask: moosub.Mask): number[][]
```

Each frame's mean colour under `mask`.

**Parameters**

- `mask` (`moosub.Mask`): The pixels, the frames' size.

**Returns**

- `colors` (`number[][]`): An `{r, g, b}` of numbers a frame.

**Errors**: When the mask is empty or not the frames' size.

#### `moosub.Frames:mean_color_at`

*For document scripts, since API 5.*

```lua
function moosub.Frames:mean_color_at(i: integer, mask: moosub.Mask): number, number, number
```

Frame `i`'s mean colour under `mask`.

**Parameters**

- `i` (`integer`): The frame, from 1.
- `mask` (`moosub.Mask`): The pixels, the frames' size.

**Returns**

- `r` (`number`): Red.
- `g` (`number`): Green.
- `b` (`number`): Blue.

**Errors**: When the mask is empty or not the frames' size.

#### `moosub.Frames:distances`

*For document scripts, since API 7.*

```lua
function moosub.Frames:distances(mask: moosub.Mask, reference: integer): integer[]
```

How far each frame is from frame `reference` under
`mask`: the sum of every masked pixel's channels'
absolute differences.

**Parameters**

- `mask` (`moosub.Mask`): The pixels, the frames' size.
- `reference` (`integer`): The frame to measure from, from 1.

**Returns**

- `distances` (`integer[]`): A distance a frame.

**Errors**: When the mask is not the frames' size.

#### `moosub.Frames:projections`

*For document scripts, since API 7.*

```lua
function moosub.Frames:projections(mask: moosub.Mask, full: integer, faint: integer): number[]
```

How far each frame went from frame `faint` towards
frame `full` under `mask`, 0 to 1: the masked pixels'
offsets from `faint` projected on `full`'s (a fade's
opacity).

**Parameters**

- `mask` (`moosub.Mask`): The pixels, the frames' size.
- `full` (`integer`): The frame at full strength, from 1.
- `faint` (`integer`): The faintest frame, from 1.

**Returns**

- `opacities` (`number[]`): An opacity a frame.

**Errors**: When the mask is not the frames' size.

#### `moosub.Frames:shifts`

*For document scripts, since API 7.*

```lua
function moosub.Frames:shifts(opts: table?): number[][]
```

How far (in pixels) each frame's picture moved from
the first's: the peak of their phase correlation, to
a fraction of a pixel, over the middle of the green
channel less black bars. `{dark = 20}` is how bright
a bar's rows and columns are at most (their mean over
every frame), `{patch = 384}` the side of the middle
square correlated, cut to a size the FFT is quick at.

**Parameters**

- `opts` (`table?`): `dark` and `patch`.

**Returns**

- `shifts` (`number[][]`): An `{dx, dy}` a frame, the first `{0, 0}`.

**Example**

```lua
local dx, dy = table.unpack(frames:shifts({dark = 20})[2])
```

### `moosub.Mask`

*For document scripts, since API 5.*

Some pixels of a frame, kept in Rust.

| field | type | |
|---|---|---|
| `width` | `integer` | Its width in pixels. |
| `height` | `integer` | Its height in pixels. |

#### `moosub.Mask:count`

*For document scripts, since API 5.*

```lua
function moosub.Mask:count(): integer
```

How many pixels are in it.

**Returns**

- `count` (`integer`): The count.

#### `moosub.Mask:eroded`

*For document scripts, since API 5.*

```lua
function moosub.Mask:eroded(): moosub.Mask
```

The pixels whose neighbours above, below, left and
right (those inside the frame) are all in it too: the
mask less its edges.

**Returns**

- `mask` (`moosub.Mask`): The smaller mask.

#### `moosub.Mask:bbox`

*For document scripts, since API 5.*

```lua
function moosub.Mask:bbox(low: number, high: number): number?, number?, number?, number?
```

Its extent less stray pixels: percentiles of its
pixels' columns and rows, interpolated as numpy's
`percentile`. All nil for an empty mask.

**Parameters**

- `low` (`number`): The low percentile, 0 to 100.
- `high` (`number`): The high percentile.

**Returns**

- `left` (`number?`): The columns' low percentile.
- `top` (`number?`): The rows' low percentile.
- `right` (`number?`): The columns' high percentile.
- `bottom` (`number?`): The rows' high percentile.

**Example**

```lua
local left, top, right, bottom = mask:bbox(1, 99)
```

## JSON

JSON to and from Lua values, for the programs plugins talk to. `null` has no Lua value, so it reads as `moosub.json.null`, and that writes as `null`. A table is an array when its keys are `1` to `n` (an empty table too: it writes as `[]`), else an object, whose keys must all be strings.

### `moosub.json.encode`

*For plugins.*

```lua
function moosub.json.encode(value: any?): string
```

The JSON text of a Lua value.

Strings must be UTF-8 and stay as they are (no `\u` escapes
for non-ASCII). Whole numbers stay integers; a float that is
not finite cannot be written.

**Parameters**

- `value` (`any?`): A nil, boolean, number, string, the module's `null` or a table of them.

**Returns**

- `json` (`string`): One line of JSON.

**Errors**: When `value` holds a function, a userdata, a non-finite number, a string that isn't UTF-8, a table with mixed keys or one nested deeper than 128 levels.

**Example**

```lua
local payload = moosub.json.encode({id = 1, text = "こんにちは", tags = {"a", "b"}})
-- {"id":1,"tags":["a","b"],"text":"こんにちは"}
```

### `moosub.json.decode`

*For plugins.*

```lua
function moosub.json.decode(json: string): any
```

The Lua value of JSON text.

Numbers without a fraction or exponent that fit an integer read
as integers, the others as floats.

**Parameters**

- `json` (`string`): The JSON text.

**Returns**

- `value` (`any`): The value; the module's `null` for `null`.

**Errors**: When `json` isn't valid JSON, with where.

**Example**

```lua
local answer = moosub.json.decode(output)
local ok, value = pcall(moosub.json.decode, "{")
```

### `moosub.json.null`

*For plugins.*

```lua
moosub.json.null: lightuserdata
```

What JSON's `null` reads as, and writes as.

## INI files

Settings files such as a plugin's `remote.ini`: `[section]` headers and `key = value` (or `key: value`) lines. Keys read lower-cased, values trimmed. A line starting with `#` or `;` is a comment, and so is the rest of a line after whitespace and one of them; an indented line goes on with the value before it, after a newline.

### `moosub.ini.parse`

*For plugins.*

```lua
function moosub.ini.parse(text: string): table<string, table<string, string>>
```

The sections of INI text.

**Parameters**

- `text` (`string`): The text.

**Returns**

- `sections` (`table<string, table<string, string>>`): Each section's name to its keys and values, all strings.

**Errors**: When a line is neither a header, a pair, a comment nor a continuation, or a pair comes before the first header, naming the line.

**Example**

```lua
local ini = moosub.ini.parse("[remote]\nhost = gpubox # my box\n")
-- ini.remote.host == "gpubox"
```

### `moosub.ini.read`

*For plugins.*

```lua
function moosub.ini.read(path: string): table<string, table<string, string>>
```

The sections of an INI file; none when it doesn't exist.

**Parameters**

- `path` (`string`): The file's path.

**Returns**

- `sections` (`table<string, table<string, string>>`): As `moosub.ini.parse` gives them; empty for a missing file.

**Errors**: When the file exists and can't be read as UTF-8, or as `moosub.ini.parse` refuses it.

**Example**

```lua
local remote = moosub.ini.read(moosub.config_dir .. "/remote.ini").remote
```

## Regular expressions

Regular expressions in the syntax of Rust's `regex` crate (see its documentation for the full list), with lookahead and lookbehind (`(?<=a)b`, `a(?!b)`) and backreferences (`(\w)\1`) added. Matching is on Unicode text: `\w`, `\p{L}` and `\d` are Unicode's, and `.` is one character. Positions are bytes, counted from 1 and inclusive, as `string.find` gives them, so `text:sub(m.start, m.last)` is `m.text`. A match that backtracks too far raises an error instead of running on.

### `moosub.regex.compile`

*For plugins.*

```lua
function moosub.regex.compile(pattern: string, flags: string?): moosub.Regex
```

Compiles a regular expression.

**Parameters**

- `pattern` (`string`): The pattern.
- `flags` (`string?`): Flags, any of `i` (ignore case), `m` (`^` and `$` match at each line), `s` (`.` matches a newline) and `x` (spaces and `#` comments in the pattern are ignored).

**Returns**

- `regex` (`moosub.Regex`): The expression, to match as often as needed.

**Errors**: When the pattern is invalid, saying where, or a flag is unknown.

**Example**

```lua
local rule = moosub.regex.compile("(?<![\\w-])(\\w+)\\s+\\1(?![\\w-])", "i")
```

### `moosub.Regex`

*For plugins.*

A compiled regular expression.

#### `moosub.Regex:find`

*For plugins.*

```lua
function moosub.Regex:find(text: string, init: integer?): moosub.Match?
```

The first match at or after byte `init`.

**Parameters**

- `text` (`string`): The text to search.
- `init` (`integer?`): Where to start, from 1 (1). Lookbehind still sees the text before it.

**Returns**

- `match` (`moosub.Match?`): The match; nil when there is none.

**Errors**: When the match backtracks too far.

**Example**

```lua
local m = moosub.regex.compile("(?<=\\S) {2,}(?=\\S)"):find("a  b")
-- m.start == 2, m.last == 3
```

#### `moosub.Regex:find_all`

*For plugins.*

```lua
function moosub.Regex:find_all(text: string): moosub.Match[]
```

Every match, one after the other, none overlapping.

**Parameters**

- `text` (`string`): The text to search.

**Returns**

- `matches` (`moosub.Match[]`): The matches, in order; empty when there are none.

**Errors**: When the match backtracks too far.

**Example**

```lua
for _, m in ipairs(moosub.regex.compile("\\p{Lu}+"):find_all(text)) do
  print(m.start, m.text)
end
```

#### `moosub.Regex:test`

*For plugins.*

```lua
function moosub.Regex:test(text: string): boolean
```

Whether the text has a match.

**Parameters**

- `text` (`string`): The text to search.

**Returns**

- `found` (`boolean`): True when something matches.

**Errors**: When the match backtracks too far.

#### `moosub.Regex:replace`

*For plugins.*

```lua
function moosub.Regex:replace(text: string, with: string, limit: integer?): string
```

The text with its matches replaced.

In `with`, `$1` and `${name}` are the match's groups
and `$$` is a `$`.

**Parameters**

- `text` (`string`): The text to change.
- `with` (`string`): What goes in place of each match.
- `limit` (`integer?`): Replace this many matches at most (all).

**Returns**

- `text` (`string`): The new text.

**Errors**: When the match backtracks too far.

**Example**

```lua
local plain = moosub.regex.compile("\\{[^}]*\\}"):replace(line.text, "")
```

### `moosub.Match`

*For plugins.*

One match of a regular expression.

| field | type | |
|---|---|---|
| `start` | `integer` | The first byte, from 1. |
| `last` | `integer` | The last byte, inclusive; `start - 1` for an empty match. |
| `text` | `string` | The matched text. |
| `groups` | `(string\|false)[]` | The groups by number, from 1: their text, or `false` for one that took no part in the match. |
| `named` | `table<string, string>` | The named groups' text, `(?<name>...)`; a name whose group took no part is left out. |
| `first` | `integer` | The same as `start`, as `moosub.Span` and the other ranges call their first number. |

## Plugin registration

A plugin's file runs once, when the editor starts; what it registers then stays for the session. These live in `moosub` next to the tag helpers.

### `moosub.command`

*For plugins.*

```lua
function moosub.command(spec: moosub.CommandSpec)
```

Registers an ex command.

`:name args...` then calls `spec.run(cx, args)`. Whatever `run`
changes in the document is one undo step. When `run` raises an
error, everything it changed so far is undone and the error
shows as `Error: <message>`; `moosub.fail` shows its message as
it is. A name another command (or plugin) already has makes the
plugin fail to load, and the editor lists it as
`<plugin>: command <name>: ...`.

**Parameters**

- `spec` (`moosub.CommandSpec`): The command's name, aliases, description and `run`.

**Errors**: When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments.

**Example**

```lua
moosub.command{
  name = "upper",
  description = "upper-case the selected lines",
  range = true,
  run = function(cx, args)
    for _, i in ipairs(cx:selection()) do
      cx:edit(i, {text = cx:line(i).text:upper()})
    end
  end,
}
```

### `moosub.motion`

*For plugins.*

```lua
function moosub.motion(spec: moosub.MotionSpec)
```

Registers a motion: a command that says where the cursor goes,
for a key to move by, or for an operator to act up to
(`dj`).

`spec.target(cx, args)` gets a read-only `moosub.MotionCx` and
returns the line to go to, from 1, or nil to stay. A line past
the document's ends is clamped. It cannot change the document.
An error shows as the editor's own commands' do and the cursor
stays. Names are as `moosub.command`'s.

**Parameters**

- `spec` (`moosub.MotionSpec`): The motion's name, aliases, description and `run`.

**Errors**: When `spec.name` or `spec.target` is missing or of the wrong type, or `spec.args` doesn't declare arguments.

**Example**

```lua
moosub.motion{
  name = "jump_ten",
  target = function(cx, args)
    local n = (args.count or 1) * 10
    return math.min((cx:current() or 1) + n, cx:count())
  end,
}
```

### `moosub.operator`

*For plugins.*

```lua
function moosub.operator(spec: moosub.OperatorSpec)
```

Registers an operator: a command that acts on the lines a
motion covers (`dj`), the lines selected, or with the key
typed twice (`dd`), the current line and as many after it as
the count says.

`spec.run(cx, span, args)` gets the ordinary `cx` and the
`moosub.Span` it acts on, and is one undo step, as a command is.
Names are as `moosub.command`'s.

**Parameters**

- `spec` (`moosub.OperatorSpec`): The operator's name, aliases, description and `run`.

**Errors**: When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments.

**Example**

```lua
moosub.operator{
  name = "shout",
  run = function(cx, span, args)
    for _, i in ipairs(span:lines()) do
      cx:edit(i, {text = cx:line(i).text:upper()})
    end
  end,
}
```

### `moosub.fail`

*For plugins.*

```lua
function moosub.fail(message: string)
```

Stops the running command and shows `message` as it is.

Use it for an error the user should read, such as a bad
argument: other errors show as `Error: <message>`, with Lua's
position in front. Like any error in a command, it undoes what
the command changed so far. It never returns.

**Parameters**

- `message` (`string`): What to show.

**Errors**: Always: that is how it stops the command.

**Example**

```lua
local ms = math.tointeger(tonumber(args[1]))
if not ms then moosub.fail("nudge: give a whole number of ms") end
```

### `moosub.usage`

*For plugins.*

```lua
function moosub.usage(message: string)
```

Stops the running command over a bad argument, as the editor's
own commands do: `message` shows as `<command>: <message>`.

Like `moosub.fail` otherwise: it undoes what the command
changed so far, and never returns.

**Parameters**

- `message` (`string`): What's wrong with the arguments.

**Errors**: Always: that is how it stops the command.

**Example**

```lua
if not args[1] then moosub.usage("needs a name") end
```

### `moosub.time`

*For plugins.*

```lua
function moosub.time(word: string): moosub.Time?, string?
```

Reads a time argument as the timing commands take it: `1:02.5`,
`300ms`, `2.5s`, `12f` (frames), any of them signed (`+300ms`)
to be relative.

**Parameters**

- `word` (`string`): The word.

**Returns**

- `time` (`moosub.Time?`): The time; nil when `word` isn't one.
- `error` (`string?`): Why not, when it isn't (`invalid time "x"`).

**Example**

```lua
local time, err = moosub.time(args[1])
if not time then moosub.usage(err) end
```

### `moosub.setting_names`

*For plugins.*

```lua
function moosub.setting_names(): string[]
```

The names of all the settings, sorted.

**Returns**

- `names` (`string[]`): The names.

### `moosub.format_time`

*For plugins.*

```lua
function moosub.format_time(ms: integer): string
```

Writes `ms` as the editor shows times: `0:01:02.500`.

**Parameters**

- `ms` (`integer`): The time in ms.

**Returns**

- `text` (`string`): The text.

### `moosub.split_karaoke`

*For plugins.*

```lua
function moosub.split_karaoke(text: string): integer[]?, string[]?
```

Cuts `text` at its karaoke tags (`\k`, `\K`, `\kf`, `\ko`): each
tag times the text that follows it, and the other override tags
in its block go with that text. What comes before the first tag
is dropped when it has neither tags nor text. Nil without
karaoke tags.

**Parameters**

- `text` (`string`): The line's text.

**Returns**

- `durations` (`integer[]?`): How long each syllable lasts, in ms.
- `texts` (`string[]?`): What each one holds: its text, behind a block of the other tags it had.

### `moosub.karaoke_ends`

*For plugins.*

```lua
function moosub.karaoke_ends(text: string): integer[]
```

Where each syllable of `text` ends, in ms after the line's
start: its karaoke tags (`\k`, `\K`, `\kf`, `\ko`) time the
text that follows them, one syllable each. Empty without tags.
Syllable `n` lasts from `ends[n - 1]` (0 for the first) to
`ends[n]`; boundary `n` is between syllables `n` and `n + 1`, at
`ends[n]`.

**Parameters**

- `text` (`string`): The line's text.

**Returns**

- `ends` (`integer[]`): The syllables' ends.

### `moosub.karaoke_move_boundary`

*For plugins.*

```lua
function moosub.karaoke_move_boundary(text: string, boundary: integer, offset_ms: integer, duration_ms: integer): string
```

`text` with karaoke boundary `boundary` moved to `offset_ms` after
the line's start, to the nearest centisecond.

Only the two syllables on either side of it change, and the
boundary stays between them: a syllable can shrink to nothing,
never turn inside out. The last syllable then ends where the
line does (`duration_ms`), taking up or giving back whatever the
tags were off by. A boundary that doesn't exist leaves `text`
as it is.

**Parameters**

- `text` (`string`): The line's text.
- `boundary` (`integer`): The boundary, from 1.
- `offset_ms` (`integer`): Where it goes, in ms after the line's start.
- `duration_ms` (`integer`): How long the line lasts, in ms.

**Returns**

- `text` (`string`): The new text.

### `moosub.karaoke_split_syllable`

*For plugins.*

```lua
function moosub.karaoke_split_syllable(text: string, offset_ms: integer): string?, integer?
```

`text` with the karaoke syllable that `offset_ms` after the
line's start falls in cut in two there; the new tag goes in a
block of its own. A syllable of one character (or none) keeps it
and the right half is a held note with no text.

**Parameters**

- `text` (`string`): The line's text.
- `offset_ms` (`integer`): Where to cut, in ms after the line's start.

**Returns**

- `text` (`string?`): The new text; nil when no syllable runs there, or a half would last nothing.
- `boundary` (`integer?`): The boundary the cut made, from 1.

### `moosub.karaoke_join_syllable`

*For plugins.*

```lua
function moosub.karaoke_join_syllable(text: string, syllable: integer): string?
```

`text` with karaoke syllable `syllable` and the one after it made
one: their durations add up in the first's tag and the second's
tag goes. Nil without both.

**Parameters**

- `text` (`string`): The line's text.
- `syllable` (`integer`): The first of the two syllables, from 1.

**Returns**

- `text` (`string?`): The new text.

### `moosub.lint`

*For plugins.*

```lua
function moosub.lint(checker: moosub.Checker)
```

Adds a line checker, which runs on every line of every document
the editor checks.

The checker gets the same context and returns the same problems
as a document's own `lint` (see `moosub.Checker`). A checker that
raises an error, or returns something that isn't a list of
problems, finds nothing; the editor says why once per message.

**Parameters**

- `checker` (`moosub.Checker`): The checker.

**Errors**: When `checker` isn't a function.

**Example**

```lua
moosub.lint(function(context)
  local text = context.line.text
  local first, last = text:find("%.%.%.")
  if not first then return {} end
  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
end)
```

### `moosub.lint_text`

*For plugins.*

```lua
function moosub.lint_text(checker: moosub.TextChecker)
```

Adds a text checker, which runs on the text of every line the
editor checks, and on the text being typed in the editing field.

The checker gets the text as the document holds it (a hard line
break is `\N`) and the language it is checked as, and returns
problems as `moosub.lint` does. Unlike a line checker it sees no
context, so the editor can ask it about text that isn't in the
document yet, and applies the `fix` of its problems with `:fix`.
One that raises an error, or returns something that isn't a list
of problems, finds nothing; the editor says why once per message.

**Parameters**

- `checker` (`moosub.TextChecker`): The checker.

**Errors**: When `checker` isn't a function.

**Example**

```lua
moosub.lint_text(function(text, language)
  local first, last = text:find("%.%.%.")
  if not first then return {} end
  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
end)
```

### `moosub.on`

*For plugins.*

```lua
function moosub.on(event: string, handler: moosub.KeyHandler)
```

Calls `handler` whenever the editor has an event of kind
`event`. The one kind so far is `"key"`: a key chord finished
(a binding with its count and register, an operator with its
motion, a key bound to nothing, or a character typed), and the
handler gets a `moosub.KeyPress`. Typed text is only counted.
A handler that raises an error is told about once per message,
and called again on the next event.

**Parameters**

- `event` (`string`): The kind of event: `"key"`.
- `handler` (`moosub.KeyHandler`): What to call.

**Errors**: When `event` isn't a kind the editor has, or `handler` isn't a function.

**Example**

```lua
local count = 0
moosub.on("key", function(press)
  count = count + #press.bindings
end)
```

### `moosub.config_dir`

*For plugins.*

```lua
moosub.config_dir: string
```

The editor's configuration directory, where `plugins/` is: the
place for a plugin's own settings files.

### `moosub.Time`

*For plugins.*

A time argument, as `moosub.time` reads it; `cx:resolve_time` turns it into ms.

| field | type | |
|---|---|---|
| `ms` | `integer` | The time in ms; 0 for one in frames. |
| `relative` | `boolean` | Whether it was signed: a move from a time, not a time. |
| `frames` | `integer?` | The frames, for one in frames (`12f`, `-1f`). |

### `moosub.KeyPress`

*For plugins.*

A finished key chord, as a `moosub.on("key", ...)` handler gets it.

| field | type | |
|---|---|---|
| `mode` | `string` | The editor's mode when the chord started, as `bindings.txt` names it: `timing`, `text_normal`, ... |
| `keys` | `string` | The chord's keys, joined (`3dd`, `"ayy`, `<c-d>`); a character typed as text is left out. |
| `bindings` | `moosub.KeyBinding[]` | The bindings it ran, in order (an operator, then its motion); empty for typing or a key bound to nothing. |
| `typed` | `integer` | How many characters it typed into a field, the command line or a list's filter. |
| `document` | `string?` | The active document's file, if it has one. |

### `moosub.KeyBinding`

*For plugins.*

A key binding, as `cx:bindings` lists it and a `moosub.KeyPress` names the ones it ran.

| field | type | |
|---|---|---|
| `mode` | `string` | The mode it is bound in, as `bindings.txt` names it (`any` for every mode). |
| `keys` | `string` | Its keys, joined (`gK`, `<c-d>`). |
| `command` | `string` | Its command line; a sequence's steps are joined by ` ; `. |

### `moosub.Spot`

*For plugins.*

A place in the document, as `cx:spots` lists them.

| field | type | |
|---|---|---|
| `name` | `string?` | The mark's name; nil for a jump or a change. |
| `line` | `integer` | The line's number, from 1. |
| `column` | `integer` | The column, from 0, in characters of the text. |
| `text` | `string` | The line's text. |

### `moosub.Playback`

*For plugins.*

The player's state, as `cx:playback` gives it.

| field | type | |
|---|---|---|
| `speed` | `number` | The speed, a factor: 1.0 is normal. |
| `volume` | `integer` | The volume, 0 to 100. |
| `muted` | `boolean` | Whether the audio is muted. |

### `moosub.SettingInfo`

*For plugins.*

What `cx:describe_setting` tells of a setting.

| field | type | |
|---|---|---|
| `text` | `string` | The setting as `:set name?` shows it: `name=value`. |
| `boolean` | `boolean` | Whether it is an on/off setting. |
| `restart` | `boolean` | Whether it is only read at startup. |
| `changed` | `boolean` | Whether its value differs from its default. |
| `doc` | `string` | What the setting's doc comment says; empty when it has none. |
| `state` | `boolean` | Whether it is the program's own memory (window size, waveform zoom, `ui.` settings) rather than a choice. |

### `moosub.PlaybackEdit`

*For plugins.*

What `cx:set_playback` changes: any of the player's state.

| field | type | |
|---|---|---|
| `speed` | `number?` | The speed, a factor: 1.0 is normal. |
| `volume` | `integer?` | The volume, 0 to 100. |
| `muted` | `boolean?` | Whether the audio is muted. |

### `moosub.LinePiece`

*For plugins.*

One of the lines `cx:split_line` cuts a line into.

| field | type | |
|---|---|---|
| `start_time` | `integer` | Where it starts, in ms. |
| `end_time` | `integer` | Where it ends, in ms. |
| `text` | `string` | Its text. |

### `moosub.CommandSpec`

*For plugins.*

What `moosub.command` registers.

| field | type | |
|---|---|---|
| `name` | `string` | The command's name, typed after `:`. |
| `run` | `fun(cx: moosub.Cx, args: moosub.CommandArgs)` | Runs the command; `args` holds the words typed after the name. |
| `aliases` | `string[]?` | Other names the command answers to. |
| `description` | `string?` | One line for the command list and completion. |
| `range` | `boolean?` | Whether it takes a range (`:3,7name`): the lines in it are selected while it runs, so `cx:selection()` is the range. Without it a range is an error. Default false. |
| `complete` | `string[]?` | The words the command line offers after the name, besides the options and choices `args` declares. |
| `args` | `(string\|moosub.Arg\|moosub.ArgGroup)[]?` | The arguments the command takes, declared as Python's argparse does (without abbreviations or `-h`): the words typed are read by them, a bad one refused with argparse's message and the usage line (`sort_subs: argument field: invalid choice: 'x' (choose from actor, end) (usage: sort_subs [--reverse] {actor,end})`), and `run`'s `args` holds each one's value by its `dest`. Without it, `run` gets the words as they are. |
| `positional_only` | `boolean?` | With `args`: every word is a positional, even one starting with `-` (`:shift -1.2s`), as after argparse's `--`. Default false. |
| `hidden` | `boolean?` | Whether the command is left out of the command list and completion; it can still be run by name or key. Default false. |

### `moosub.Arg`

*For plugins.*

One argument in `moosub.CommandSpec.args`: its names first, (`args[1]` onwards: one for a positional, the spellings of an option), then argparse's `add_argument` keywords. A name starting with `-` makes an option (`--name value` or `--name=value`), else a positional. A bare string stands for `{name}`, but an option given so is a flag (`action = "store_true"`). Its value in `args` is under its `dest`: the first long name without its dashes, `-` read as `_`; nil when not given and without a default.

| field | type | |
|---|---|---|
| `action` | `"store_true"?` | `\"store_true\"` for a flag: true when given, else false. |
| `type` | `string\|fun(word: string): (string\|number\|boolean\|nil)` | What its words are read as: `\"string\"` (the default), `\"int\"`, `\"float\"`, `\"time\"` (a `moosub.Time`, as `moosub.time` reads it), or a function of the word giving its value (a string, number or boolean), or nil and the message to refuse it with (`unknown color 'x'`), as argparse's `type=` function does. |
| `nargs` | `string?` | A positional's word count: `\"?\"` (one if there is one), `\"*\"` (any), `\"+\"` (at least one) or `\"...\"` (every word left, options too). Those but `\"?\"` give a list. |
| `choices` | `(string\|integer\|number)[]?` | The only values it takes, of its type. |
| `default` | `any` | Its value when not given. |
| `required` | `boolean?` | Whether an option must be given. Default false. |
| `metavar` | `string?` | What stands for its value in the usage line. |
| `dest` | `string?` | The key of its value in `args`. |

### `moosub.ArgGroup`

*For plugins.*

Options of which at most one may be given (argparse's mutually exclusive group), in `moosub.CommandSpec.args`.

| field | type | |
|---|---|---|
| `one_of` | `(string\|moosub.Arg)[]` | The options, each as in a command's `args`. |
| `required` | `boolean?` | Whether one must be given. Default false. |

### `moosub.MotionSpec`

*For plugins.*

What `moosub.motion` registers.

| field | type | |
|---|---|---|
| `name` | `string` | The motion's name, typed after `:` or bound to a key. |
| `target` | `fun(cx: moosub.MotionCx, args: moosub.CommandArgs): integer?` | Returns the line to go to, from 1; nil to stay. `args` is as a command's, with `args.count` the count typed. |
| `aliases` | `string[]?` | Other names the motion answers to. |
| `description` | `string?` | One line for the command list and completion. |
| `hidden` | `boolean?` | Whether it is left out of the command list and completion. Default false. |
| `complete` | `string[]?` | The words completion offers after the name. |
| `args` | `(string\|moosub.Arg\|moosub.ArgGroup)[]?` | The arguments it takes, declared as a command's `args` are. |
| `positional_only` | `boolean?` | With `args`: every word is a positional, even one starting with `-` (`:relative -1`). Default false. |

### `moosub.OperatorSpec`

*For plugins.*

What `moosub.operator` registers.

| field | type | |
|---|---|---|
| `name` | `string` | The operator's name, typed after `:` or bound to a key. |
| `run` | `fun(cx: moosub.Cx, span: moosub.Span, args: moosub.CommandArgs)` | Acts on `span`; `args` is as a command's. |
| `aliases` | `string[]?` | Other names the operator answers to. |
| `description` | `string?` | One line for the command list and completion. |
| `hidden` | `boolean?` | Whether it is left out of the command list and completion. Default false. |
| `complete` | `string[]?` | The words completion offers after the name. |
| `args` | `(string\|moosub.Arg\|moosub.ArgGroup)[]?` | The arguments it takes, declared as a command's `args` are. |
| `positional_only` | `boolean?` | With `args`: every word is a positional, even one starting with `-`. Default false. |

### `moosub.CommandArgs`

*For plugins.*

What a command's `run` gets after `cx`: the words typed after its name, `args[1]` onwards, split as a shell would (quotes keep spaces). `:upper a 'b c'` gives `{"a", "b c"}`.

| field | type | |
|---|---|---|
| `[integer]` | `string` | A word, from 1. |
| `count` | `integer?` | The count the command was run with, as a key binding passes one; nil when there is none (a command typed after `:` has none). |
| `register` | `string?` | The register typed before the command (`"a` gives `"a"`), for it to pass on to `cx:yank_lines` and `cx:delete_lines`; nil when none was typed. |

## Command context

A command's `run` gets `cx`, its handle on the editor and the active document. It is valid only while `run` runs: keep the values its methods return, not `cx` itself. Lines are numbered from 1, as Lua's lists are; the editor shows them the same way. The methods that read or change the document raise `No document open` when there is none; `run` and `flash` work without one, and `lines` raises on its first step.

### `moosub.Cx`

*For plugins.*

A command's handle on the editor (see above).

#### `moosub.Cx:count`

*For plugins.*

```lua
function moosub.Cx:count(): integer
```

How many lines the document has.

**Returns**

- `n` (`integer`): The number of lines.

#### `moosub.Cx:line`

*For plugins.*

```lua
function moosub.Cx:line(i: integer): moosub.Line?
```

Line `i`, as it is now.

The view keeps the line as it was read: after `cx:edit(i, ...)`
read it again for the new values.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Returns**

- `line` (`moosub.Line?`): The line; nil when there's no line `i`.

#### `moosub.Cx:lines`

*For plugins.*

```lua
function moosub.Cx:lines(): (fun(cx: moosub.Cx, i: integer): integer?, moosub.Line?), moosub.Cx, integer
```

Every line, for a generic `for`, without copying them.

**Returns**

- `next` (`fun(cx: moosub.Cx, i: integer): integer?, moosub.Line?`): The iterator function.
- `cx` (`moosub.Cx`): Its state, `cx`.
- `start` (`integer`): Its start, 0.

**Example**

```lua
for i, line in cx:lines() do
  if line.text == "" then cx:flash(("line %d is empty"):format(i)) end
end
```

#### `moosub.Cx:find`

*For plugins.*

```lua
function moosub.Cx:find(fields: moosub.LineFields): integer[]
```

The lines whose fields have all the values given, compared
without reading every line into Lua: a whole-document search
that costs only the lines it finds.

**Parameters**

- `fields` (`moosub.LineFields`): The values to look for, as `cx:edit` takes them.

**Returns**

- `lines` (`integer[]`): Their numbers, from 1, in order; empty when none match.

**Errors**: When a field is as `cx:edit` refuses.

**Example**

```lua
for _, i in ipairs(cx:find({actor = "Bob"})) do
  cx:edit(i, {actor = "Carol"})
end
```

#### `moosub.Cx:current`

*For plugins.*

```lua
function moosub.Cx:current(): integer?
```

The line the cursor is on.

**Returns**

- `i` (`integer?`): Its number, from 1; nil when the document has no lines.

#### `moosub.Cx:selection`

*For plugins.*

```lua
function moosub.Cx:selection(): integer[]
```

The lines the command works on: the selection, the range of
`:A,Bname`, or the current line when nothing is selected.

**Returns**

- `lines` (`integer[]`): Their numbers, from 1, in order; empty when there are none.

#### `moosub.Cx:range`

*For plugins.*

```lua
function moosub.Cx:range(): integer?, integer?
```

The span of lines the command works on: from the selection's
first line to its last, the range of `:A,Bname`, or the
current line when nothing is selected.

**Returns**

- `first` (`integer?`): Its first line, from 1; nil when there are no lines.
- `last` (`integer?`): Its last line.

#### `moosub.Cx:resolve_time`

*For plugins.*

```lua
function moosub.Cx:resolve_time(time: moosub.Time, from_ms: integer): integer?, string?
```

The time `time` names, from `from_ms` when it's relative:
frames count on the video's frame times.

**Parameters**

- `time` (`moosub.Time`): The time.
- `from_ms` (`integer`): What a relative time moves from, in ms.

**Returns**

- `ms` (`integer?`): The time in ms (a relative one in ms stops at 0); nil when it's in frames and no video is open.
- `error` (`string?`): Why not (`times in frames need a video`).

#### `moosub.Cx:set_boundary`

*For plugins.*

```lua
function moosub.Cx:set_boundary(i: integer, edge: string, ms: integer)
```

Moves line `i`'s start or end to `ms`, as the timing
commands do: with the `timing_autoglue` setting, the
neighbour ending (or starting) on the same frame goes along.

**Parameters**

- `i` (`integer`): The line's number, from 1.
- `edge` (`string`): `"start"` or `"end"`.
- `ms` (`integer`): The new time in ms.

**Errors**: When there's no line `i`, or `edge` is neither.

#### `moosub.Cx:visual`

*For plugins.*

```lua
function moosub.Cx:visual(): integer?, integer?
```

The visual selection's first and last line; nil when there's
none. Unlike `range`, never the current line alone.

**Returns**

- `first` (`integer?`): Its first line, from 1.
- `last` (`integer?`): Its last line.

#### `moosub.Cx:set_visual`

*For plugins.*

```lua
function moosub.Cx:set_visual(first: integer?, last: integer?)
```

Makes lines `first` to `last` the visual selection, or
clears it when called with no lines. The lines aren't
checked against the document: a selection can outlast the
lines it covered.

**Parameters**

- `first` (`integer?`): Where it starts, from 1.
- `last` (`integer?`): Where it ends.

#### `moosub.Cx:swap_visual_ends`

*For plugins.*

```lua
function moosub.Cx:swap_visual_ends()
```

Makes the other end of the visual selection the active one,
and the current line: where the cursor goes on `o`. Does
nothing without a selection.

#### `moosub.Cx:toggle_current_selected`

*For plugins.*

```lua
function moosub.Cx:toggle_current_selected()
```

Toggles the current line in the selection: selected when it
was not, left out when it was, the selection gone when it
ends up empty.

#### `moosub.Cx:move_lines`

*For plugins.*

```lua
function moosub.Cx:move_lines(lines: integer[], direction: integer): boolean
```

Moves `lines` one slot up (`direction` -1) or down (1) each,
past whatever line is there, keeping their order; the current
line and the selection go with them.

**Parameters**

- `lines` (`integer[]`): The lines' numbers, from 1.
- `direction` (`integer`): -1 or 1.

**Returns**

- `moved` (`boolean`): False when a line was already at the edge: nothing moved.

**Example**

```lua
local lines = cx:selection()
if cx:move_lines(lines, -1) then
  for k, i in ipairs(lines) do lines[k] = i - 1 end
end
```

#### `moosub.Cx:permute`

*For plugins.*

```lua
function moosub.Cx:permute(first: integer, order: integer[])
```

Reorders the lines from `first` on: the line now `order[1]`
goes first, and so on. Each line keeps its fields, and the
current line and the selection stay where they are.

**Parameters**

- `first` (`integer`): Where the reordered lines start, from 1.
- `order` (`integer[]`): Line numbers from `first` to `first + #order - 1`, each once.

**Errors**: When `order` isn't such a reordering.

**Example**

```lua
-- reverses lines 3 to 5
cx:permute(3, {5, 4, 3})
```

#### `moosub.Cx:edit`

*For plugins.*

```lua
function moosub.Cx:edit(i: integer, fields: moosub.LineFields)
```

Changes some of line `i`'s fields.

**Parameters**

- `i` (`integer`): The line's number, from 1.
- `fields` (`moosub.LineFields`): The fields to set; the others stay as they are.

**Errors**: When there's no line `i`, when a field isn't one lines have, or when a value has the wrong type (`start_time wants an integer`).

**Example**

```lua
local line = cx:line(i)
cx:edit(i, {end_time = line.end_time + 500, note = "extended"})
```

#### `moosub.Cx:new_line`

*For plugins.*

```lua
function moosub.Cx:new_line(i: integer)
```

Inserts a blank line before line `i`, as the editor's own
insert does: it takes the gap's times (up to five seconds
after the line before, ending by the line after), becomes
the current line, and the selection is cleared.

`i` may be one past the last line, to append; a document
with no lines takes `i` 1.

**Parameters**

- `i` (`integer`): The line to insert before, from 1.

**Errors**: When `i` is past the end by more than one.

#### `moosub.Cx:insert`

*For plugins.*

```lua
function moosub.Cx:insert(i: integer, fields: moosub.LineFields?)
```

Inserts a new line before line `i`.

The new line is an empty dialogue line with the fields given.
In a multilingual document it takes `texts` and `neutral`
like the others, and its `text` is the language being
edited. `i` may be one past the last line, to append.

**Parameters**

- `i` (`integer`): Where the new line goes, from 1 to `cx:count() + 1`.
- `fields` (`moosub.LineFields?`): Its fields; nil for an empty line.

**Errors**: When `i` is out of range, or a field is as `cx:edit` refuses.

**Example**

```lua
local line = cx:line(i)
cx:insert(i + 1, {
  text = "(continued)",
  start_time = line.end_time,
  end_time = line.end_time + 1000,
  style = line.style,
})
```

#### `moosub.Cx:remove`

*For plugins.*

```lua
function moosub.Cx:remove(i: integer, n: integer?)
```

Removes `n` lines starting at line `i`.

Fewer go when the document ends first; an `n` under 1 removes
one.

**Parameters**

- `i` (`integer`): The first line to remove, from 1.
- `n` (`integer?`): How many; default 1.

**Errors**: When there's no line `i`.

#### `moosub.Cx:yank_lines`

*For plugins.*

```lua
function moosub.Cx:yank_lines(lines: integer[]|moosub.Span, reg: string?)
```

Puts lines in a register, as yanking them does: whole
subtitles, pasted back as lines. They need not be next to
each other. The lines are shared with the document, not
copied, so a long span costs the same as a short one.

**Parameters**

- `lines` (`integer[]|moosub.Span`): The lines' numbers, from 1, kept in this order; or a `moosub.Span`, which is faster for a long one.
- `reg` (`string?`): The register's name: `"a"` to `"z"`, `"A"` to `"Z"` to add to one, `"0"` to `"9"`, `"-"`, `"_"` or `"\""` (the default). Like a yank, it sets `"0"` unless it is named.

**Errors**: When one is not a line, or `reg` names no register.

#### `moosub.Cx:register`

*For plugins.*

```lua
function moosub.Cx:register(reg: string): string?, boolean?, integer?
```

What a register holds, for a command that shows or uses it.

**Parameters**

- `reg` (`string`): The register's name, as for `reg` of `cx:yank_lines`.

**Returns**

- `text` (`string?`): Its text (whole subtitles a row each); nil when empty.
- `linewise` (`boolean?`): Whether it is whole lines, as a yank of lines leaves it.
- `lines` (`integer?`): How many subtitles, when it holds whole ones.

**Errors**: When `reg` names no register.

**Example**

```lua
local text, linewise = cx:register("a")
```

#### `moosub.Cx:delete_lines`

*For plugins.*

```lua
function moosub.Cx:delete_lines(lines: integer[]|moosub.Span, reg: string?)
```

Removes lines, all at once and as one edit: the cursor goes
to the first removed position (or the last line if that is
gone), and the selection is dropped. Unlike `cx:remove` the
lines need not be next to each other. With `reg` the
lines are also put in that register, as a delete does
(it sets `"\""` and `"1"`, moving `"1"` to `"8"` down a
place, but not `"0"`); without, they are not kept.

**Parameters**

- `lines` (`integer[]|moosub.Span`): The lines' numbers, from 1, in any order; or a `moosub.Span`, which is faster for a long one.
- `reg` (`string?`): The register to keep them in, as for `cx:yank_lines`; nil to keep nothing.

**Errors**: When one is not a line, or `reg` names no register.

#### `moosub.Cx:info`

*For plugins.*

```lua
function moosub.Cx:info(key: string): string?
```

A `[Script Info]` value.

**Parameters**

- `key` (`string`): Its key, as written in the file: `"PlayResX"`.

**Returns**

- `value` (`string?`): The value; nil when the key isn't there.

#### `moosub.Cx:set_info`

*For plugins.*

```lua
function moosub.Cx:set_info(key: string, value: string?)
```

Sets or removes a `[Script Info]` value.

**Parameters**

- `key` (`string`): Its key.
- `value` (`string?`): The new value; nil removes the key.

#### `moosub.Cx:path`

*For plugins.*

```lua
function moosub.Cx:path(): string?
```

The document's file.

**Returns**

- `path` (`string?`): Its path; nil for a document never saved.

#### `moosub.Cx:run`

*For plugins.*

```lua
function moosub.Cx:run(name: string, ...: string)
```

Runs another command, as `:name words...` would, within this
command's undo step.

**Parameters**

- `name` (`string`): The command's name or alias.
- `...` (`string`): Its words.

**Errors**: When the command doesn't exist or fails: the error is its message, shown as it is if not caught.

**Example**

```lua
cx:run("sub_delete")
```

#### `moosub.Cx:run_counted`

*For plugins.*

```lua
function moosub.Cx:run_counted(count: integer?, name: string, ...: string)
```

Runs another command with a count, as a key typed after
`count` would, within this command's undo step.

**Parameters**

- `count` (`integer?`): The count; nil for none (which is not 1: some commands tell the two apart).
- `name` (`string`): The command's name or alias.
- `...` (`string`): Its words.

**Errors**: When the command doesn't exist or fails: the error is its message, shown as it is if not caught.

**Example**

```lua
cx:run_counted(3, "relative", "1") -- three lines down
```

#### `moosub.Cx:flash`

*For plugins.*

```lua
function moosub.Cx:flash(message: string)
```

Shows `message` in the editor's footer.

**Parameters**

- `message` (`string`): What to show.

#### `moosub.Cx:clear_flash`

*For plugins.*

```lua
function moosub.Cx:clear_flash()
```

Clears the message line.

#### `moosub.Cx:show_list`

*For plugins.*

```lua
function moosub.Cx:show_list(title: string, rows: string[])
```

Shows `rows` over the grid under `title`, as a popup list
the user closes.

**Parameters**

- `title` (`string`): The popup's title.
- `rows` (`string[]`): Its rows, top first.

**Example**

```lua
cx:show_list("Actors", {"Mako (2)", "Guy (1)"})
```

#### `moosub.Cx:problems`

*For plugins.*

```lua
function moosub.Cx:problems(): moosub.DocumentProblem[]
```

Everything the checkers (the editor's and the plugins') find
in the document, the lines top first and each line's
problems in the order its checkers found them. A checker
sees the video's scene cuts and the document's language, as
it does while the editor marks the grid.

**Returns**

- `found` (`moosub.DocumentProblem[]`): The problems.

**Example**

```lua
for _, found in ipairs(cx:problems()) do
  print(found.line, found.message)
end
```

#### `moosub.Cx:spots`

*For plugins.*

```lua
function moosub.Cx:spots(kind: string): moosub.Spot[]
```

The places marks, the jump list or the change list name that
are still in the document, as `:marks`, `:jumps` and
`:changes` list them: marks by name, the others oldest
first.

**Parameters**

- `kind` (`string`): `"marks"`, `"jumps"` or `"changes"`.

**Returns**

- `spots` (`moosub.Spot[]`): The places.

**Errors**: When `kind` is none of those.

**Example**

```lua
for _, spot in ipairs(cx:spots("marks")) do
  print(spot.name, spot.line, spot.text)
end
```

#### `moosub.Cx:bindings`

*For plugins.*

```lua
function moosub.Cx:bindings(): moosub.KeyBinding[]
```

Every key binding, the bundled ones with the user's
changes, sorted by mode and keys.

**Returns**

- `bindings` (`moosub.KeyBinding[]`): The bindings.

**Example**

```lua
for _, binding in ipairs(cx:bindings()) do
  print(binding.mode, binding.keys, binding.command)
end
```

#### `moosub.Cx:playback`

*For plugins.*

```lua
function moosub.Cx:playback(): moosub.Playback
```

The player's speed, volume and mute.

**Returns**

- `state` (`moosub.Playback`): The player's state.

#### `moosub.Cx:set_playback`

*For plugins.*

```lua
function moosub.Cx:set_playback(fields: moosub.PlaybackEdit)
```

Sets the player's speed, volume or mute: the fields given.

The speed is clamped to what the player takes, the volume
to 0..100; a field left out stays as it is.

**Parameters**

- `fields` (`moosub.PlaybackEdit`): The fields to change.

**Errors**: When a field has the wrong type.

**Example**

```lua
local volume = cx:playback().volume
cx:set_playback({volume = volume + 5})
```

#### `moosub.Cx:fit_video`

*For plugins.*

```lua
function moosub.Cx:fit_video()
```

Asks the frontend to size the video pane to the picture's
aspect, so it shows no bars; a frontend without panes
ignores it.

#### `moosub.Cx:resize_pane`

*For plugins.*

```lua
function moosub.Cx:resize_pane(split: string, steps: integer)
```

Asks the frontend to move a splitter by `steps` of a
twentieth of its length each: `media` grows the video and
the spectrogram over the grid, `video` the video over the
spectrogram; negative steps shrink them. A frontend
without panes ignores it.

**Parameters**

- `split` (`string`): `media` or `video`.
- `steps` (`integer`): How far, negative to shrink.

#### `moosub.Cx:toggle_fullscreen`

*For plugins.*

```lua
function moosub.Cx:toggle_fullscreen()
```

Asks the frontend to switch its window in or out of
fullscreen; a frontend without a window ignores it.

#### `moosub.Cx:style`

*For plugins.*

```lua
function moosub.Cx:style(name: string): moosub.Style?
```

The style `name` as the document's lines use it: its own, or
one its includes bring in (only its own while an include
can't be read).

The styles are read once, when a command first asks.

**Parameters**

- `name` (`string`): The style's name.

**Returns**

- `style` (`moosub.Style?`): The style; nil when there's none of that name.

#### `moosub.Cx:style_names`

*For plugins.*

```lua
function moosub.Cx:style_names(): string[]
```

The names of the styles the document itself defines, in
its order; the ones its includes bring in are not among
them.

**Returns**

- `names` (`string[]`): The names.

#### `moosub.Cx:mode`

*For plugins.*

```lua
function moosub.Cx:mode(): string
```

The editor's mode: `"normal"`, `"timing"`, `"visual"`,
`"op_pending"`, `"command_line"`, `"text_normal"`,
`"text_insert"`, `"text_visual"` or `"overlay"`.

**Returns**

- `mode` (`string`): The mode's name.

#### `moosub.Cx:viewport`

*For plugins.*

```lua
function moosub.Cx:viewport(): integer, integer
```

The grid's visible window: the line at its top and how many
rows it shows.

**Returns**

- `top` (`integer`): The first visible line, from 1.
- `height` (`integer`): How many rows the grid shows.

#### `moosub.Cx:set_viewport_top`

*For plugins.*

```lua
function moosub.Cx:set_viewport_top(top: integer)
```

Scrolls the grid so line `top` is its first visible one,
leaving the cursor and the selection where they are. `top`
is not clamped: past the document's end the grid shows
nothing.

**Parameters**

- `top` (`integer`): The line to show first, from 1.

**Errors**: When `top` is less than 1.

#### `moosub.Cx:reopen_field_edit`

*For plugins.*

```lua
function moosub.Cx:reopen_field_edit(i: integer)
```

Moves text normal mode's edit to line `i`, as a click on
that line does: what was typed is written back to the old
line, `i` becomes the current line, and the same field of it
opens for editing. Does nothing in any other mode.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Errors**: When there's no line `i`.

#### `moosub.Cx:enter_timing_once`

*For plugins.*

```lua
function moosub.Cx:enter_timing_once()
```

Borrows timing mode for the next key, as `<c-t>` does, like
vim's insert-mode `<c-o>`: what was typed in the field is
written to the line, the key runs in timing mode, then the
mode and the edit come back. Does nothing while a key is
already borrowed, or in the command line or an overlay.

#### `moosub.Cx:normal_mode`

*For plugins.*

```lua
function moosub.Cx:normal_mode()
```

Returns to normal mode, as an edit made from visual mode
does once it's done.

#### `moosub.Cx:position`

*For plugins.*

```lua
function moosub.Cx:position(): integer?
```

The playhead, in ms; nil with no video.

**Returns**

- `ms` (`integer?`): Where the playhead is.

#### `moosub.Cx:playing`

*For plugins.*

```lua
function moosub.Cx:playing(): boolean
```

Whether the video is playing.

**Returns**

- `playing` (`boolean`): False when paused or with no video.

#### `moosub.Cx:set_current`

*For plugins.*

```lua
function moosub.Cx:set_current(i: integer, follow: boolean?)
```

Makes line `i` current; with `follow` false, the playhead
stays where it is instead of seeking to the line.

**Parameters**

- `i` (`integer`): The line's number, from 1.
- `follow` (`boolean?`): Whether the playhead goes to the line. Default true.

**Errors**: When there's no line `i`.

#### `moosub.Cx:setting`

*For plugins.*

```lua
function moosub.Cx:setting(name: string): boolean|integer|number|string
```

A setting's value, as `:set name` shows it: a boolean, an
integer, a number, or a string (a color as `#rrggbb`).

**Parameters**

- `name` (`string`): The setting's name.

**Returns**

- `value` (`boolean|integer|number|string`): Its value.

**Errors**: When there's no setting `name`.

**Example**

```lua
local ms = cx:setting("default_sub_duration_ms")
```

#### `moosub.Cx:set_setting`

*For plugins.*

```lua
function moosub.Cx:set_setting(name: string, value: boolean|integer|number|string)
```

Sets a setting, as `:set name=value` does: the value is
checked and clamped to the setting's range.

**Parameters**

- `name` (`string`): The setting's name.
- `value` (`boolean|integer|number|string`): Its new value.

**Errors**: When there's no setting `name`, or `value` isn't one it takes.

**Example**

```lua
cx:set_setting("waveform_span_ms", 6000)
```

#### `moosub.Cx:describe_setting`

*For plugins.*

```lua
function moosub.Cx:describe_setting(name: string): moosub.SettingInfo?
```

What is known of a setting: how `:set` shows it, and
whether it is on/off, needs a restart or was changed.

**Parameters**

- `name` (`string`): The setting's name.

**Returns**

- `info` (`moosub.SettingInfo?`): Its description; nil when there's no setting `name`.

**Example**

```lua
local info = cx:describe_setting("scrolloff")
```

#### `moosub.Cx:reset_setting`

*For plugins.*

```lua
function moosub.Cx:reset_setting(name: string)
```

Puts a setting back to its default, as `:set name&` does.

**Parameters**

- `name` (`string`): The setting's name.

**Errors**: When there's no setting `name`.

#### `moosub.Cx:step_frames`

*For plugins.*

```lua
function moosub.Cx:step_frames(ms: integer, delta: integer): integer
```

`ms` moved `delta` frames along the video (back when
negative), stopping at the first and last frame; `ms` as it
is with no video.

**Parameters**

- `ms` (`integer`): Where to start, in ms.
- `delta` (`integer`): How many frames to move.

**Returns**

- `ms` (`integer`): Where that lands, in ms.

#### `moosub.Cx:nearest_frame`

*For plugins.*

```lua
function moosub.Cx:nearest_frame(ms: integer): integer?
```

The frame nearest `ms` (the earlier one on a tie); nil with
no video.

**Parameters**

- `ms` (`integer`): The time, in ms.

**Returns**

- `ms` (`integer?`): The frame's time, in ms.

#### `moosub.Cx:mark`

*For plugins.*

```lua
function moosub.Cx:mark(kind: string, ms: integer, direction: string, steps: integer?): integer?, string?
```

The nearest keyframe (or scene change the video band found)
before or after `ms`.

**Parameters**

- `kind` (`string`): `"keyframe"` or `"scene"`.
- `ms` (`integer`): The time, in ms.
- `direction` (`string`): `"prev"` (strictly before) or `"next"` (strictly after).
- `steps` (`integer?`): How many marks that way; held to the last one there is. Defaults to 1.

**Returns**

- `ms` (`integer?`): The mark's time, in ms; nil when there's none that way.
- `error` (`string?`): Why there are no marks at all (`No scene changes (yet)`); nil when there are.

**Errors**: When `kind` or `direction` is neither.

#### `moosub.Cx:soft_broken`

*For plugins.*

```lua
function moosub.Cx:soft_broken(i: integer): string?
```

What line `i`'s text would be with the soft breaks autobreak
puts in it, as the file would be written: the text with
ASS's soft break, a backslash and a lower-case `n`, at each
break. Nil when the line needs none, has a break of its
own, isn't a line to break, or when there is no text
measurer (the editor has no renderer).

The breaks are computed for the whole document when first
asked, and not again: ask in a command that hasn't edited
the lines.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Returns**

- `text` (`string?`): The text with breaks; nil when it stays as it is.

**Errors**: When there is no such line.

**Example**

```lua
local broken = cx:soft_broken(1)
if broken then cx:flash(broken) end
```

#### `moosub.Cx:side_column`

*For plugins.*

```lua
function moosub.Cx:side_column(): string?
```

The language (or `"note"`) the side column shows next to the
text being edited, which `line.note` holds in each line.

**Returns**

- `side` (`string?`): The key; nil in a single-language document.

#### `moosub.Cx:audio_path`

*For plugins.*

```lua
function moosub.Cx:audio_path(): string?
```

The document's audio file, as the spectrogram would load it
(no fallback to the video).

**Returns**

- `path` (`string?`): The path; nil when the document has no audio file that exists.

#### `moosub.Cx:video_path`

*For plugins.*

```lua
function moosub.Cx:video_path(): string?
```

The document's video file.

**Returns**

- `path` (`string?`): The path; nil when the document has no video file that exists.

#### `moosub.Cx:frame_times`

*For plugins.*

```lua
function moosub.Cx:frame_times(): integer[]
```

When each frame of the video starts, in ms, sorted.

**Returns**

- `times` (`integer[]`): The times; empty without a video.

#### `moosub.Cx:keyframes`

*For plugins.*

```lua
function moosub.Cx:keyframes(): integer[]
```

The video's keyframes, in ms, sorted.

**Returns**

- `times` (`integer[]`): The times; empty without a video.

#### `moosub.Cx:scene_cuts`

*For plugins.*

```lua
function moosub.Cx:scene_cuts(): integer[]
```

The scene changes the video band has found so far, in ms,
sorted.

**Returns**

- `times` (`integer[]`): The times; empty with none found.

#### `moosub.Cx:no_video`

*For plugins.*

```lua
function moosub.Cx:no_video(): string
```

Why there's no video to play: its error, or `No active
video`.

**Returns**

- `reason` (`string`): What to tell the user.

#### `moosub.Cx:preview`

*For plugins.*

```lua
function moosub.Cx:preview(ms: integer)
```

Auditions the half second either side of `ms` when the
`timing_preview` setting is on, then puts the playhead back,
as the timing commands do after moving a boundary. Not while
playing.

**Parameters**

- `ms` (`integer`): The boundary, in ms.

#### `moosub.Cx:seek`

*For plugins.*

```lua
function moosub.Cx:seek(ms: integer, pause: boolean?): boolean
```

Jumps the playhead to `ms` (at least 0), dropping a range
that was playing. Nothing is shown of the line the
playhead lands in; see `set_current` for that.

**Parameters**

- `ms` (`integer`): Where to go, in ms.
- `pause` (`boolean?`): Whether to pause there too. Default false.

**Returns**

- `done` (`boolean`): False, and nothing done, with no video ready.

#### `moosub.Cx:line_at`

*For plugins.*

```lua
function moosub.Cx:line_at(ms: integer): integer?
```

The first line showing at `ms`, else the earliest one
starting after it; nil when there is neither (or no
document).

**Parameters**

- `ms` (`integer`): The time, in ms.

**Returns**

- `i` (`integer?`): The line's number, from 1.

#### `moosub.Cx:lines_spanning`

*For plugins.*

```lua
function moosub.Cx:lines_spanning(ms: integer): integer[]
```

The lines `ms` falls strictly inside: starting before it and
ending after it.

**Parameters**

- `ms` (`integer`): The time, in ms.

**Returns**

- `lines` (`integer[]`): Their numbers, from 1, in order; empty when there are none.

#### `moosub.Cx:first_starting_after`

*For plugins.*

```lua
function moosub.Cx:first_starting_after(ms: integer): integer?
```

The first line, in document order, that starts after `ms`.

**Parameters**

- `ms` (`integer`): The time, in ms.

**Returns**

- `i` (`integer?`): The line's number, from 1; nil when there is none.

#### `moosub.Cx:duplicate`

*For plugins.*

```lua
function moosub.Cx:duplicate(i: integer)
```

Inserts a copy of line `i`, with a new identity, right after
it: every field and language's text the same. The current
line and the selection stay as they are.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Errors**: When there's no line `i`.

#### `moosub.Cx:picked_boundary`

*For plugins.*

```lua
function moosub.Cx:picked_boundary(i: integer): integer?
```

The karaoke boundary picked on line `i` (`sl`, `sh` in timing
mode), from 1 between the first two syllables; nil when none
is picked, or the pick is on another line.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Returns**

- `boundary` (`integer?`): The boundary.

**Errors**: When there's no line `i`.

#### `moosub.Cx:pick_boundary`

*For plugins.*

```lua
function moosub.Cx:pick_boundary(i: integer, boundary: integer)
```

Picks karaoke boundary `boundary` of line `i`, as the pick
keys do: the next ones work from it.

**Parameters**

- `i` (`integer`): The line's number, from 1.
- `boundary` (`integer`): The boundary, from 1 between the first two syllables.

**Errors**: When there's no line `i`.

#### `moosub.Cx:split_line`

*For plugins.*

```lua
function moosub.Cx:split_line(i: integer, pieces: moosub.LinePiece[])
```

Cuts line `i` into `pieces`: the first one is line `i`
itself with new times and text, the others new lines after
it, copies of it with their own times and text. They get no
note, and in a multilingual document no text in the other
languages. The current line and the selection stay as they
are, counting lines as before.

**Parameters**

- `i` (`integer`): The line's number, from 1.
- `pieces` (`moosub.LinePiece[]`): What it becomes, in order; at least one.

**Errors**: When there's no line `i`, or no pieces.

#### `moosub.Cx:merge_lines`

*For plugins.*

```lua
function moosub.Cx:merge_lines(first: integer, last: integer, text: string, note: string, rows: boolean?)
```

Makes lines `first` to `last` one new line: a copy of line
`first` with a new identity, ending where line `last` does,
with `text` and `note`. In a multilingual document the other
languages' texts are the lines' own, one after the other.

**Parameters**

- `first` (`integer`): The first line's number, from 1.
- `last` (`integer`): The last line's number.
- `text` (`string`): The new text.
- `note` (`string`): The new note.
- `rows` (`boolean?`): Whether the other languages' texts go a row each, their own leading and trailing breaks trimmed and empty ones left out, instead of running together. Default false.

**Errors**: When there's no line `first` to `last`.

#### `moosub.Cx:snap_includes`

*For plugins.*

```lua
function moosub.Cx:snap_includes(i: integer): integer, integer, integer[]
```

Lines the edges of the lines that line `i` includes up with
this video's scene cuts, where they sit a frame or two off
the included file's own, and keeps the moves in the line's
snap field, as `:snap` does.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Returns**

- `on_cuts` (`integer`): How many edges already sit on a cut.
- `moved` (`integer`): How many edges were moved.
- `unmatched` (`integer[]`): The times, in the included file, of the edges on a cut there that found none here.

**Errors**: When there's no line `i`; fails the command when `i` includes nothing (`Not a line that includes another file`) or the cuts can't be found (`Cannot snap: no video backend`).

#### `moosub.Cx:toggle_pause`

*For plugins.*

```lua
function moosub.Cx:toggle_pause(): boolean
```

Pauses the video if it is playing, else resumes it.

**Returns**

- `done` (`boolean`): False, and nothing done, with no video ready.

#### `moosub.Cx:play_range`

*For plugins.*

```lua
function moosub.Cx:play_range(start: integer, stop: integer?, restore: integer?): boolean
```

Plays the video from `start` to `stop`, then pauses there,
or, given `restore`, goes back to `restore` and pauses.

**Parameters**

- `start` (`integer`): Where to start, in ms.
- `stop` (`integer?`): Where to stop, in ms. Nil plays on.
- `restore` (`integer?`): Where the playhead goes back to when the range is done, in ms. Nil leaves it at `stop`.

**Returns**

- `done` (`boolean`): False, and nothing done, with no video ready.

### `moosub.MotionCx`

*For plugins.*

A motion's handle on the editor: what `moosub.motion`'s `run` gets. It only reads, and is valid only while `run` runs. Lines are numbered from 1.

#### `moosub.MotionCx:count`

*For plugins.*

```lua
function moosub.MotionCx:count(): integer
```

How many lines the document has.

**Returns**

- `n` (`integer`): The number of lines.

#### `moosub.MotionCx:line`

*For plugins.*

```lua
function moosub.MotionCx:line(i: integer): moosub.Line?
```

Line `i`, as it is now.

**Parameters**

- `i` (`integer`): The line's number, from 1.

**Returns**

- `line` (`moosub.Line?`): The line; nil when there's no line `i`.

#### `moosub.MotionCx:current`

*For plugins.*

```lua
function moosub.MotionCx:current(): integer?
```

The line the cursor is on.

**Returns**

- `i` (`integer?`): Its number, from 1; nil when the document has no lines.

#### `moosub.MotionCx:viewport`

*For plugins.*

```lua
function moosub.MotionCx:viewport(): integer, integer
```

The grid's visible window: the line at its top and how
many rows it shows.

**Returns**

- `top` (`integer`): The first visible line, from 1.
- `height` (`integer`): How many rows the grid shows.

### `moosub.Span`

*For plugins.*

The lines an operator acts on, worked out as the editor does: the selected lines; or up to the motion's target; or for the key typed twice, the current line and as many after it as the count says. An operator is not run on a document without lines.

| field | type | |
|---|---|---|
| `first` | `integer` | The first line, from 1. |
| `last` | `integer` | The last line, from 1. |
| `count` | `integer` | How many lines it covers. |
| `contiguous` | `boolean` | Whether it is every line from `first` to `last`. False for a selection, which need not be. |
| `doubled` | `boolean` | Whether the operator's key was typed twice (`dd`), rather than followed by a motion; true with a selection too. |

#### `moosub.Span:lines`

*For plugins.*

```lua
function moosub.Span:lines(): integer[]
```

Every line of the span, in order, as a list: for a long
span prefer passing it to `cx:yank_lines` or
`cx:delete_lines` whole. A selection need not be
contiguous: `first` and `last` are only its ends.

**Returns**

- `lines` (`integer[]`): The lines' numbers, from 1, ascending.

## Jobs and processes

Work that takes a while, such as running another program, shouldn't freeze the editor. A *job* is a function run in steps: it waits for a process, a line of its output or a timer, and the editor goes on meanwhile. Its progress shows in the footer. When it returns, `apply` changes the document as one undo step. Only a command can start them, and none runs inside the line checkers.

Inside `work`, `proc:wait()`, `proc:read_line()` and `job:sleep(seconds)` wait; they raise `stopped` when the job was stopped, so a `pcall` around them can clean up.

### `moosub.job`

*For plugins.*

```lua
function moosub.job(spec: moosub.JobSpec): moosub.Job
```

Starts a job, which runs after the command that started it
ended.

`work(job)` runs as a coroutine. What it returns goes to
`apply(cx, result)`, which edits the document the job started
on as one undo step, even when another is open by then; when
that document was closed, nothing is applied and the editor
says so. `cx:run` doesn't work in `apply`. An error in `work`
kills the job's processes and shows as `name: error`. A name
already running can't start a second job.

**Parameters**

- `spec` (`moosub.JobSpec`): The job's name, `work`, and `apply`.

**Returns**

- `job` (`moosub.Job`): The job, to stop it.

**Errors**: When `spec` is wrong, the job's name is already running, or it isn't called from a command (or `apply` is given and no document is open).

**Example**

```lua
moosub.command{
  name = "sizes",
  run = function(cx)
    moosub.job{
      name = "sizes",
      work = function(job)
        local p = moosub.spawn{argv = {"wc", "-c", "/etc/hostname"}}
        p:wait()
        return p:read_line()
      end,
      apply = function(cx, result)
        cx:edit(1, {note = result})
      end,
    }
  end,
}
```

### `moosub.spawn`

*For plugins.*

```lua
function moosub.spawn(spec: moosub.SpawnSpec): moosub.Proc
```

Starts a process without waiting for it.

Its output and end come to `on_line` and `on_exit` as they
happen, or to a job that calls `proc:read_line()` and
`proc:wait()`. Spawned outside a job, it shows in the footer
until it ends.

**Parameters**

- `spec` (`moosub.SpawnSpec`): The program and its arguments, and what to do with them.

**Returns**

- `proc` (`moosub.Proc`): The process.

**Errors**: When `spec` is wrong, the program can't be started, or it isn't called from a command.

**Example**

```lua
moosub.spawn{
  argv = {"echo", "hello"},
  on_line = function(line) moosub.log(line) end,
}
```

### `moosub.stop_job`

*For plugins.*

```lua
function moosub.stop_job(name: string): boolean
```

Stops the job with this name, if it runs.

**Parameters**

- `name` (`string`): The job's name.

**Returns**

- `stopped` (`boolean`): Whether a job by that name was running.

**Errors**: When `name` isn't a string.

**Example**

```lua
moosub.stop_job("transcribe")
```

### `moosub.JobSpec`

*For plugins.*

What `moosub.job` starts.

| field | type | |
|---|---|---|
| `name` | `string` | Shown in the footer, and what `moosub.stop_job` takes. |
| `work` | `fun(job: moosub.Job): any` | The job's steps; what it returns goes to `apply`. |
| `apply` | `(fun(cx: moosub.Cx, result: any))?` | Changes the document once `work` returned, as one undo step. |

### `moosub.SpawnSpec`

*For plugins.*

What `moosub.spawn` starts.

| field | type | |
|---|---|---|
| `argv` | `string[]` | The program, then its arguments; no shell reads them. |
| `stdin` | `(string\|boolean)?` | A text to write to its input, which is closed after it; `true` keeps the input open for `proc:write`. Without it the process reads nothing. |
| `cwd` | `string?` | The directory it runs in. |
| `label` | `string?` | What the footer calls it outside a job (the program's name). |
| `on_line` | `(fun(line: string, stream: string))?` | Called with each line it prints: the line without its end, and `out` or `err`. |
| `on_exit` | `(fun(code: integer))?` | Called with its exit code (`-1` when a signal ended it). |

### `moosub.Job`

*For plugins.*

A running job.

#### `moosub.Job:progress`

*For plugins.*

```lua
function moosub.Job:progress(fraction: number?, label: string?)
```

Shows how far the job is in the footer.

**Parameters**

- `fraction` (`number?`): From 0 to 1; nil when not known.
- `label` (`string?`): What to call the job from now on.

**Errors**: When an argument has the wrong type.

**Example**

```lua
job:progress(0.5, "uploading")
```

#### `moosub.Job:stop`

*For plugins.*

```lua
function moosub.Job:stop()
```

Stops the job: its processes are killed, and `work`
is resumed with the error `stopped` at its next wait.
Nothing is applied.

**Errors**: Never.

**Example**

```lua
job:stop()
```

#### `moosub.Job:running`

*For plugins.*

```lua
function moosub.Job:running(): boolean
```

Whether the job still runs.

**Returns**

- `running` (`boolean`): True until `work` ended and `apply` ran.

**Errors**: Never.

**Example**

```lua
if job:running() then job:stop() end
```

#### `moosub.Job:sleep`

*For plugins.*

```lua
function moosub.Job:sleep(seconds: number)
```

Waits, inside `work`.

**Parameters**

- `seconds` (`number`): How long.

**Errors**: When called outside `work`, or the job was stopped.

**Example**

```lua
job:sleep(2)
```

### `moosub.Proc`

*For plugins.*

A process `moosub.spawn` started.

#### `moosub.Proc:write`

*For plugins.*

```lua
function moosub.Proc:write(text: string)
```

Writes to its input.

**Parameters**

- `text` (`string`): The text.

**Errors**: When its input is closed or was never kept open (`stdin = true`).

**Example**

```lua
proc:write("hello\n")
```

#### `moosub.Proc:close_stdin`

*For plugins.*

```lua
function moosub.Proc:close_stdin()
```

Closes its input, so a program reading it sees the end.

**Errors**: Never.

**Example**

```lua
proc:close_stdin()
```

#### `moosub.Proc:kill`

*For plugins.*

```lua
function moosub.Proc:kill()
```

Kills it.

**Errors**: Never.

**Example**

```lua
proc:kill()
```

#### `moosub.Proc:pid`

*For plugins.*

```lua
function moosub.Proc:pid(): integer
```

Its process number.

**Returns**

- `pid` (`integer`): The pid.

**Errors**: Never.

**Example**

```lua
local pid = proc:pid()
```

#### `moosub.Proc:exit_code`

*For plugins.*

```lua
function moosub.Proc:exit_code(): integer?
```

Its exit code, once it ended.

**Returns**

- `code` (`integer?`): The code (`-1` when a signal ended it); nil while it runs.

**Errors**: Never.

**Example**

```lua
local code = proc:exit_code()
```

#### `moosub.Proc:wait`

*For plugins.*

```lua
function moosub.Proc:wait(): integer
```

Waits for it to end, inside a job's `work`.

**Returns**

- `code` (`integer`): Its exit code.

**Errors**: When called outside `work`, or the job was stopped.

**Example**

```lua
local code = proc:wait()
```

#### `moosub.Proc:read_line`

*For plugins.*

```lua
function moosub.Proc:read_line(): string?, string?
```

Waits for its next line, inside a job's `work`; lines
not given to an `on_line` wait here.

**Returns**

- `line` (`string?`): The line without its end; nil once it ended and none is left.
- `stream` (`string?`): `out` or `err`.

**Errors**: When called outside `work`, or the job was stopped.

**Example**

```lua
local line = proc:read_line()
```

