---@meta visub

-- The visub Lua API, as lua-language-server reads it. Generated from
-- crates/visub-lua/src (see api.rs); don't edit. Point a .luarc.json's
-- "workspace.library" at this file's directory.
-- API version 3, for document scripts.

---A global function a line names in its `postprocess` field, called when the document is exported or previewed. It gets the line and the call's arguments and returns the events that replace the line: none, one or many. An empty list shows nothing.
---
---A line's `postprocess: shadowed(dx=4)` calls `shadowed(line, {dx = 4})`; a bare `postprocess: shadowed` calls it with an empty table. It runs once per exported language, and results are cached by what went into the call (the line, the arguments and the code the function can reach), so it must return the same events for the same input: no `math.random` without a fixed seed, no `os.time`.
---
---When it raises an error, runs past the time limit or returns something that isn't a list of events, the line shows as written and the editor says `Script <name> failed: <message>`, once per message.
---
---*For document scripts only.*
---@alias visub.Postprocess fun(line: visub.ScriptLine, args: visub.Args): visub.Event[]

---A line checker: a document script's global `lint`, or a function given to `visub.lint` by a plugin. The editor calls it for each line it checks, with a context that describes the line and its document, and lists the problems it returns next to its own.
---
---It runs often, after every edit, so keep it fast. One that raises an error finds nothing for that line, and the editor says `Line checker failed: <message>` once per message.
---@alias visub.Checker fun(context: visub.LintContext): visub.Problem[]

---The host's API: helpers, and for plugins the editor.
---@class visub
---@field color visub.color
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

---A postprocess call's arguments, as one table: positional ones from 1, named ones by name. `f(1.5, "a", dy=7)` gives `{1.5, "a", dy = 7}`. The call uses Python's literal syntax, so files written for bubblesub2 keep working: numbers, strings in either quote, `True`, `False`, `None` (or `true`, `false`, `nil`), and lists or tuples of these, which become tables. `None` becomes nil, so a named argument given as `None` reads as absent.
---
---*For document scripts only.*
---@class visub.Args
---@field [string|integer] any An argument: positional ones from 1, named ones by name.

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

---The line a postprocess function is called with, read-only. `text` is the line's text in the language being exported. It is valid only during the call: copy the values a script wants to keep.
---
---*For document scripts only.*
---@class visub.ScriptLine
---@field text string The text in the language being exported.
---@field start_time integer When it starts, in ms.
---@field end_time integer When it ends, in ms.
---@field style string Its style's name.
---@field actor string Its actor (speaker) name; `""` when none.
---@field layer integer Its layer: higher layers draw on top.
---@field margin_l integer Its left margin in pixels; 0 means the style's.
---@field margin_r integer Its right margin in pixels; 0 means the style's.
---@field margin_v integer Its vertical margin in pixels; 0 means the style's.
---@field effect string Its ASS `Effect` field; `""` when none.
---@field language string The language being exported, as the document's `Languages` name it: `"en"`, `"pl"`.
---@field info table<string, string> The document's `[Script Info]`, key to value, as written.
---@field style_info? visub.Style The line's style; nil when the document has no style of that name.
---@field play_res visub.PlayRes The script's resolution, `PlayResX` and `PlayResY` (384 by 288 when the document doesn't say).
---@field video? string The document's video file, as its `Video File` header names it and resolved against the document's folder; nil when it names none.
---@field video_crop? visub.Crop The picture in the video, from the `Video Crop` header (its includes' counted); nil when there's none or it isn't `W:H:X:Y`.
local ScriptLine = {}

---A copy of the line with the fields `fields` names replaced,
---as Python's `dataclasses.replace(line, ...)`: for handing
---another function the line with, say, another text.
---
---Only the fields an event has can be replaced; the copy
---keeps the line's `language`, `info`, `style_info`,
---`play_res`, `video` and `video_crop`, and stays valid
---after the call. `style_info` stays the original line's
---even when `style` is replaced, as in Python.
---
---*For document scripts only.*
---
---Errors: When `fields` names a field events don't have, or gives one a value of the wrong type (a float in an integer field, `1000.0` included).
---
---Example:
---```lua
---local _, rest = visub.split_tags(line.text)
---local bare = line:with{text = rest}
---```
---@param fields visub.LineEdit The fields to replace, by name.
---@return visub.ScriptLine line The copy.
function ScriptLine:with(fields) end

---One line a postprocess function returns, as a table. Only `text` is needed: a field left out takes the value of the line the function was called with, so `{text = "x"}` is the line with another text. A field events don't have (such as `note`) is an error, and so is a float in an integer field (`1000.0` included).
---
---*For document scripts only.*
---@class visub.Event
---@field text string The event's text, with any override tags.
---@field start_time? integer When it starts, in ms.
---@field end_time? integer When it ends, in ms.
---@field style? string Its style's name.
---@field actor? string Its actor name.
---@field layer? integer Its layer.
---@field margin_l? integer Its left margin in pixels.
---@field margin_r? integer Its right margin in pixels.
---@field margin_v? integer Its vertical margin in pixels.
---@field effect? string Its ASS `Effect` field.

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

---The script's resolution: the coordinates `\pos` and the margins are in.
---
---*For document scripts only.*
---@class visub.PlayRes
---@field x integer `PlayResX`.
---@field y integer `PlayResY`.

---A rectangle of the video file, in its pixels: the part `Video Crop: W:H:X:Y` says is the picture.
---
---*For document scripts only.*
---@class visub.Crop
---@field x integer Its left edge.
---@field y integer Its top edge.
---@field width integer Its width.
---@field height integer Its height.

---The fields `line:with` replaces, as a table: any of an event's.
---
---*For document scripts only.*
---@class visub.LineEdit
---@field text? string The text.
---@field start_time? integer When it starts, in ms.
---@field end_time? integer When it ends, in ms.
---@field style? string Its style's name.
---@field actor? string Its actor name.
---@field layer? integer Its layer.
---@field margin_l? integer Its left margin in pixels.
---@field margin_r? integer Its right margin in pixels.
---@field margin_v? integer Its vertical margin in pixels.
---@field effect? string Its ASS `Effect` field.

---A reading over a stretch of text: `reading` goes above `text:sub(start, last)`.
---@class visub.Ruby
---@field start integer The first byte of the stretch, 1-based.
---@field last integer The last byte of the stretch, inclusive.
---@field reading string The reading, in hiragana.

