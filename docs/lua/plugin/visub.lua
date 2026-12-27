---@meta visub

-- The visub Lua API, as lua-language-server reads it. Generated from
-- crates/visub-lua/src (see api.rs); don't edit. Point a .luarc.json's
-- "workspace.library" at this file's directory.
-- API version 3, for plugins.

---A line checker: a document script's global `lint`, or a function given to `visub.lint` by a plugin. The editor calls it for each line it checks, with a context that describes the line and its document, and lists the problems it returns next to its own.
---
---It runs often, after every edit, so keep it fast. One that raises an error finds nothing for that line, and the editor says `Line checker failed: <message>` once per message.
---@alias visub.Checker fun(context: visub.LintContext): visub.Problem[]

---The host's API: helpers, and for plugins the editor.
---@class visub
---@field color visub.color
---@field config_dir string The editor's configuration directory, where `plugins/` is: the place for a plugin's own settings files.
visub = {}

---ASS colours to and from red, green and blue. ASS writes a colour as `&HBBGGRR&`: hexadecimal blue, green and red, and in a style an alpha byte before them (`&H00FFFFFF`).
---@class visub.color
visub.color = {}

---Splits a text into its leading override block's contents and the
---text after the block.
---
---Only a block at the very start counts: in `Hi {\i1}there` there
---is none, and the whole text is the rest. Only the first block is
---split off; a second one right after it stays in the rest.
---
---Errors: When `text` is neither a string nor a number (a number is taken as its decimal text).
---
---Example:
---```lua
---local tags, rest = visub.split_tags("{\\pos(320,40)\\blur3}Hi")
----- tags == "\\pos(320,40)\\blur3", rest == "Hi"
---```
---@param text string The text to split, usually `line.text`.
---@return string tags The contents of the leading `{...}`, without the braces; `""` when the text doesn't start with one.
---@return string rest The text after the block; all of `text` when there is none.
function visub.split_tags(text) end

---The arguments of the last `\name` tag in an override block.
---
---A tag with parentheses gives its comma-separated arguments,
---trimmed: `{"320", "40"}` for `\pos(320,40)`. A tag without them
---gives its value as the one argument: `{"8"}` for `\an8`,
---`{"Arial"}` for `\fnArial`. The arguments stay strings; convert
---them with `tonumber`. When the tag appears more than once, the
---last one wins, as it does in libass.
---
---Errors: When `tags` or `name` is neither a string nor a number.
---
---Example:
---```lua
---local tags = visub.split_tags(line.text)
---local pos = visub.tag_args(tags, "pos")
---if pos then
---  local x, y = tonumber(pos[1]), tonumber(pos[2])
---end
---```
---@param tags string An override block's contents, as `visub.split_tags` returns them.
---@param name string The tag's name without the backslash: `"pos"`, `"an"`, `"1c"`.
---@return string[]? args The arguments, from 1; nil when the tag isn't there.
function visub.tag_args(tags, name) end

---An override block's contents without every tag of the given
---names.
---
---Each name drops all of its tags, with their arguments:
---`visub.without_tags("\\pos(1,2)\\blur3", "pos")` is `"\\blur3"`.
---Names that aren't there are ignored.
---
---Errors: When `tags` or a name is neither a string nor a number.
---
---Example:
---```lua
---local tags, rest = visub.split_tags(line.text)
----- the same line, moved by the caller: drop its own position
---local text = "{" .. visub.without_tags(tags, "pos", "move") .. "}" .. rest
---```
---@param tags string An override block's contents.
---@param ... string The names of the tags to drop, without the backslash.
---@return string tags What is left of `tags`.
function visub.without_tags(tags, ...) end

---An override block's contents fixed for an event cut out of the
---line, starting `offset` ms after the line's start.
---
---A script that splits a line into several events in time (one
---per frame, say) needs each piece's tags to pick up where the
---line was at that moment. `\t` times move back by `offset`: a
---transform already over becomes its end state, and one under
---way keeps a start before the event, which libass follows. A
---`\fad` becomes the `\fade` that keeps the line's fade at that
---point.
---
---Errors: When `offset` or `duration` isn't an integer (a float such as `1.5` is refused too).
---
---Example:
---```lua
---local tags, rest = visub.split_tags(line.text)
---local length = line.end_time - line.start_time
---local events = {}
---for offset = 0, length - 1, 1000 do
---  events[#events + 1] = {
---    text = "{" .. visub.shift_times(tags, offset, length) .. "}" .. rest,
---    start_time = line.start_time + offset,
---    end_time = math.min(line.start_time + offset + 1000, line.end_time),
---  }
---end
---return events
---```
---@param tags string An override block's contents.
---@param offset integer Where the event starts, in ms after the line's start.
---@param duration integer The whole line's duration, in ms.
---@return string tags The tags for the event.
function visub.shift_times(tags, offset, duration) end

---The red, green and blue of an ASS colour.
---
---The `&`s around it and the `H` before it are optional, and only
---its last six hexadecimal digits count, so a style's colour
---with its alpha byte (`&H80FFFFFF`) reads as its colour alone.
---
---Errors: When `color` isn't hexadecimal digits once the `&`s and the `H` are taken off.
---
---Example:
---```lua
---local r, g, b = visub.color.parse("&H0080FF&")
----- r == 255, g == 128, b == 0
---```
---@param color string The colour as ASS writes it: `"&H0000FF&"`, `"&H00FFFFFF"`.
---@return integer r Red, 0 to 255.
---@return integer g Green, 0 to 255.
---@return integer b Blue, 0 to 255.
function visub.color.parse(color) end

---An ASS colour, `&HBBGGRR&`, from red, green and blue.
---
---Each is rounded to the nearest integer, a half to the even one
---(as Python's `round`), and clamped to 0 to 255, so the means and
---blends a script computes can go in as they are.
---
---Errors: When a channel is NaN or not a number.
---
---Example:
---```lua
---visub.color.format(255, 127.5, -3) -- "&H0080FF&"
---```
---@param r number Red.
---@param g number Green.
---@param b number Blue.
---@return string color The colour, with upper-case digits: `"&H0080FF&"`.
function visub.color.format(r, g, b) end

---The readings of a text's kanji, in order.
---
---One entry per word that has a reading, without its okurigana:
---食べる gives `た` over 食 alone. `start` and `last` are byte
---positions of `text`, 1-based and inclusive, as `string.sub`
---takes them. Words the dictionary does not know get none, and a
---text without kanji gives an empty table.
---
---Errors: When `text` is neither a string nor a number.
---
---Example:
---```lua
---local rubies = visub.furigana("食べる")
----- rubies[1] == { start = 1, last = 3, reading = "た" }
---if rubies then
---  for _, ruby in ipairs(rubies) do
---    print(("食べる"):sub(ruby.start, ruby.last), ruby.reading)
---  end
---end
---```
---@param text string The text to read, such as a line's text without its tags.
---@return visub.Ruby[]? rubies The readings in hiragana; nil when the dictionary is not available.
function visub.furigana(text) end

---Registers an ex command.
---
---`:name args...` then calls `spec.run(cx, args)`. Whatever `run`
---changes in the document is one undo step. When `run` raises an
---error, everything it changed so far is undone and the error
---shows as `Error: <message>`; `visub.fail` shows its message as
---it is. A name another command (or plugin) already has makes the
---plugin fail to load, and the editor lists it as
---`<plugin>: command <name>: ...`.
---
---*For plugins only.*
---
---Errors: When `spec.name` or `spec.run` is missing or of the wrong type.
---
---Example:
---```lua
---visub.command{
---  name = "upper",
---  description = "upper-case the selected lines",
---  range = true,
---  run = function(cx, args)
---    for _, i in ipairs(cx:selection()) do
---      cx:edit(i, {text = cx:line(i).text:upper()})
---    end
---  end,
---}
---```
---@param spec visub.CommandSpec The command's name, aliases, description and `run`.
function visub.command(spec) end

---Stops the running command and shows `message` as it is.
---
---Use it for an error the user should read, such as a bad
---argument: other errors show as `Error: <message>`, with Lua's
---position in front. Like any error in a command, it undoes what
---the command changed so far. It never returns.
---
---*For plugins only.*
---
---Errors: Always: that is how it stops the command.
---
---Example:
---```lua
---local ms = math.tointeger(tonumber(args[1]))
---if not ms then visub.fail("nudge: give a whole number of ms") end
---```
---@param message string What to show.
function visub.fail(message) end

---Adds a line checker, which runs on every line of every document
---the editor checks.
---
---The checker gets the same context and returns the same problems
---as a document's own `lint` (see `visub.Checker`). A checker that
---raises an error, or returns something that isn't a list of
---problems, finds nothing; the editor says why once per message.
---
---*For plugins only.*
---
---Errors: When `checker` isn't a function.
---
---Example:
---```lua
---visub.lint(function(context)
---  local text = context.line.text
---  local first, last = text:find("%.%.%.")
---  if not first then return {} end
---  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
---end)
---```
---@param checker visub.Checker The checker.
function visub.lint(checker) end

---What a line checker gets: the line, where it is, and its document. Within one pass over a document the same table serves every line, with the line's fields changed: don't keep it, or its views, past the call.
---@class visub.LintContext
---@field line visub.Line The line being checked.
---@field index integer Its number, from 1.
---@field language string The language being checked.
---@field lines visub.Line[] Every line of the document, read-only, from 1 (`#lines`, `lines[i]`, `ipairs`).
---@field script_info table<string, string> The document's `[Script Info]`, key to value.
---@field styles table<string, visub.Style> The document's styles, by name.
---@field scene_changes_ms integer[] The video's scene changes, in ms, sorted; empty without a video.
---@field frame_times_ms integer[] When each video frame starts, in ms, sorted; empty without a video.

---A problem a checker found, as a table: the span of the line's text it is about, why, and optionally the text that should replace the span. Spans are byte positions as `string.find` returns them, so `first, last = text:find(...)` fits as is. Positions past the text are clamped to it.
---@class visub.Problem
---@field first integer Where the span starts: a byte position, from 1.
---@field last integer Where it ends: the position of its last byte, inclusive. `last = first - 1` is an empty span at `first`.
---@field message string What is wrong, shown to the user.
---@field fix? string What the span should be instead, when that is safe to apply without looking (`:fix` applies it).

---A line of the document, read-only: what `cx:line(i)` and `context.lines[i]` give. It keeps the line as it was when read; editing the document afterwards doesn't change it. Unlike `visub.ScriptLine`, `text` is the line's text in the language being edited.
---@class visub.Line
---@field text string Its text.
---@field start_time integer When it starts, in ms.
---@field end_time integer When it ends, in ms.
---@field style string Its style's name.
---@field actor string Its actor name; `""` when none.
---@field layer integer Its layer.
---@field margin_l integer Its left margin in pixels; 0 means the style's.
---@field margin_r integer Its right margin in pixels; 0 means the style's.
---@field margin_v integer Its vertical margin in pixels; 0 means the style's.
---@field effect string Its ASS `Effect` field.
---@field postprocess string The postprocess call it names, as written: `"f(dy=7)"`; `""` when none.
---@field note string Its translator's note; `""` when none.
---@field comment boolean Whether it's a comment rather than dialogue.
---@field kind string Its event type, as the file writes it: `"Dialogue"`, `"Comment"`, or another type kept as it was.

---The fields `cx:edit` and `cx:insert` set, as a table: any of `visub.Line`'s. A name lines don't have, or a value of the wrong type, is an error; a float in an integer field (`1000.0` included) is the wrong type.
---
---*For plugins only.*
---@class visub.LineFields
---@field text? string Its text.
---@field start_time? integer When it starts, in ms.
---@field end_time? integer When it ends, in ms.
---@field style? string Its style's name.
---@field actor? string Its actor name.
---@field layer? integer Its layer.
---@field margin_l? integer Its left margin in pixels.
---@field margin_r? integer Its right margin in pixels.
---@field margin_v? integer Its vertical margin in pixels.
---@field effect? string Its ASS `Effect` field.
---@field postprocess? string The postprocess call it names.
---@field note? string Its translator's note.
---@field comment? boolean Whether it's a comment rather than dialogue.
---@field kind? string Its event type: `"Dialogue"`, `"Comment"`, or another.

---A style of the document's `[V4+ Styles]`, as a table of its fields. Colours are ASS colour strings as written (`"&H00FFFFFF"`, alpha then blue, green, red).
---@class visub.Style
---@field name string Its name.
---@field font_name string Its font family.
---@field font_size number Its font size.
---@field primary_colour string The fill colour (`\1c`).
---@field secondary_colour string The karaoke colour (`\2c`).
---@field outline_colour string The border colour (`\3c`).
---@field back_colour string The shadow colour (`\4c`).
---@field bold boolean Bold.
---@field italic boolean Italic.
---@field underline boolean Underlined.
---@field strike_out boolean Struck out.
---@field scale_x number Horizontal scale, in percent.
---@field scale_y number Vertical scale, in percent.
---@field spacing number Extra space between letters, in pixels.
---@field angle number Rotation about the z axis, in degrees.
---@field outline number Border width, in pixels.
---@field shadow number Shadow distance, in pixels.
---@field border_style integer 1 for a border and shadow, 3 for an opaque box.
---@field alignment integer Numpad alignment, 1 to 9 (`\an`).
---@field margin_l integer Left margin, in pixels.
---@field margin_r integer Right margin, in pixels.
---@field margin_v integer Vertical margin, in pixels.
---@field encoding integer The font's character set, as ASS numbers it.

---A reading over a stretch of text: `reading` goes above `text:sub(start, last)`.
---@class visub.Ruby
---@field start integer The first byte of the stretch, 1-based.
---@field last integer The last byte of the stretch, inclusive.
---@field reading string The reading, in hiragana.

---What `visub.command` registers.
---
---*For plugins only.*
---@class visub.CommandSpec
---@field name string The command's name, typed after `:`.
---@field run fun(cx: visub.Cx, args: visub.CommandArgs) Runs the command; `args` holds the words typed after the name.
---@field aliases? string[] Other names the command answers to.
---@field description? string One line for the command list and completion.
---@field range? boolean Whether it takes a range (`:3,7name`): the lines in it are selected while it runs, so `cx:selection()` is the range. Without it a range is an error. Default false.

---What a command's `run` gets after `cx`: the words typed after its name, `args[1]` onwards, split as a shell would (quotes keep spaces). `:upper a 'b c'` gives `{"a", "b c"}`.
---
---*For plugins only.*
---@class visub.CommandArgs
---@field [integer] string A word, from 1.
---@field count? integer The count the command was run with, as a key binding passes one; nil when there is none (a command typed after `:` has none).

---A command's handle on the editor (see above).
---
---*For plugins only.*
---@class visub.Cx
local Cx = {}

---How many lines the document has.
---
---*For plugins only.*
---@return integer n The number of lines.
function Cx:count() end

---Line `i`, as it is now.
---
---The view keeps the line as it was read: after `cx:edit(i, ...)`
---read it again for the new values.
---
---*For plugins only.*
---@param i integer The line's number, from 1.
---@return visub.Line? line The line; nil when there's no line `i`.
function Cx:line(i) end

---Every line, for a generic `for`, without copying them.
---
---*For plugins only.*
---
---Example:
---```lua
---for i, line in cx:lines() do
---  if line.text == "" then cx:flash(("line %d is empty"):format(i)) end
---end
---```
---@return (fun(cx: visub.Cx, i: integer): integer?, visub.Line?) next The iterator function.
---@return visub.Cx cx Its state, `cx`.
---@return integer start Its start, 0.
function Cx:lines() end

---The line the cursor is on.
---
---*For plugins only.*
---@return integer? i Its number, from 1; nil when the document has no lines.
function Cx:current() end

---The lines the command works on: the selection, the range of
---`:A,Bname`, or the current line when nothing is selected.
---
---*For plugins only.*
---@return integer[] lines Their numbers, from 1, in order; empty when there are none.
function Cx:selection() end

---Changes some of line `i`'s fields.
---
---*For plugins only.*
---
---Errors: When there's no line `i`, when a field isn't one lines have, or when a value has the wrong type (`start_time wants an integer`).
---
---Example:
---```lua
---local line = cx:line(i)
---cx:edit(i, {end_time = line.end_time + 500, note = "extended"})
---```
---@param i integer The line's number, from 1.
---@param fields visub.LineFields The fields to set; the others stay as they are.
function Cx:edit(i, fields) end

---Inserts a new line before line `i`.
---
---The new line is an empty dialogue line with the fields given.
---`i` may be one past the last line, to append.
---
---*For plugins only.*
---
---Errors: When `i` is out of range, or a field is as `cx:edit` refuses.
---
---Example:
---```lua
---local line = cx:line(i)
---cx:insert(i + 1, {
---  text = "(continued)",
---  start_time = line.end_time,
---  end_time = line.end_time + 1000,
---  style = line.style,
---})
---```
---@param i integer Where the new line goes, from 1 to `cx:count() + 1`.
---@param fields? visub.LineFields Its fields; nil for an empty line.
function Cx:insert(i, fields) end

---Removes `n` lines starting at line `i`.
---
---Fewer go when the document ends first; an `n` under 1 removes
---one.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The first line to remove, from 1.
---@param n? integer How many; default 1.
function Cx:remove(i, n) end

---A `[Script Info]` value.
---
---*For plugins only.*
---@param key string Its key, as written in the file: `"PlayResX"`.
---@return string? value The value; nil when the key isn't there.
function Cx:info(key) end

---Sets or removes a `[Script Info]` value.
---
---*For plugins only.*
---@param key string Its key.
---@param value? string The new value; nil removes the key.
function Cx:set_info(key, value) end

---The document's file.
---
---*For plugins only.*
---@return string? path Its path; nil for a document never saved.
function Cx:path() end

---Runs another command, as `:name words...` would, within this
---command's undo step.
---
---*For plugins only.*
---
---Errors: When the command doesn't exist or fails: the error is its message, shown as it is if not caught.
---
---Example:
---```lua
---cx:run("sub_delete")
---```
---@param name string The command's name or alias.
---@param ... string Its words.
function Cx:run(name, ...) end

---Shows `message` in the editor's footer.
---
---*For plugins only.*
---@param message string What to show.
function Cx:flash(message) end

