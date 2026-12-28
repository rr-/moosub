---@meta moosub

-- The moosub Lua API, as lua-language-server reads it. Generated from
-- crates/moosub-lua/src (see api.rs); don't edit. Point a .luarc.json's
-- "workspace.library" at this file's directory.
-- API version 7, for document scripts.

---A global function a line names in its `postprocess` field, called when the document is exported or previewed. It gets the line and the call's arguments and returns the events that replace the line: none, one or many. An empty list shows nothing.
---
---A line's `postprocess: shadowed(dx=4)` calls `shadowed(line, {dx = 4})`; a bare `postprocess: shadowed` calls it with an empty table. It runs once per exported language, and results are cached by what went into the call (the line, the arguments and the code the function can reach), so it must return the same events for the same input: no `math.random` without a fixed seed, no `os.time`.
---
---When it raises an error, runs past the time limit or returns something that isn't a list of events, the line shows as written and the editor says `Script <name> failed: <message>`, once per message.
---
---*For document scripts only.*
---@alias moosub.Postprocess fun(line: moosub.ScriptLine, args: moosub.Args): moosub.Event[]

---A line checker: a document script's global `lint`, or a function given to `moosub.lint` by a plugin. The editor calls it for each line it checks, with a context that describes the line and its document, and lists the problems it returns next to its own.
---
---It runs often, after every edit, so keep it fast. One that raises an error finds nothing for that line, and the editor says `Line checker failed: <message>` once per message.
---@alias moosub.Checker fun(context: moosub.LintContext): moosub.Problem[]

---The host's API: helpers, and for plugins the editor.
---@class moosub
---@field color moosub.color
moosub = {}

---ASS colours to and from red, green and blue. ASS writes a colour as `&HBBGGRR&`: hexadecimal blue, green and red, and in a style an alpha byte before them (`&H00FFFFFF`).
---@class moosub.color
moosub.color = {}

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
---local tags, rest = moosub.split_tags("{\\pos(320,40)\\blur3}Hi")
----- tags == "\\pos(320,40)\\blur3", rest == "Hi"
---```
---@param text string The text to split, usually `line.text`.
---@return string tags The contents of the leading `{...}`, without the braces; `""` when the text doesn't start with one.
---@return string rest The text after the block; all of `text` when there is none.
function moosub.split_tags(text) end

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
---local tags = moosub.split_tags(line.text)
---local pos = moosub.tag_args(tags, "pos")
---if pos then
---  local x, y = tonumber(pos[1]), tonumber(pos[2])
---end
---```
---@param tags string An override block's contents, as `moosub.split_tags` returns them.
---@param name string The tag's name without the backslash: `"pos"`, `"an"`, `"1c"`.
---@return string[]? args The arguments, from 1; nil when the tag isn't there.
function moosub.tag_args(tags, name) end

---An override block's contents without every tag of the given
---names.
---
---Each name drops all of its tags, with their arguments:
---`moosub.without_tags("\\pos(1,2)\\blur3", "pos")` is `"\\blur3"`.
---Names that aren't there are ignored.
---
---Errors: When `tags` or a name is neither a string nor a number.
---
---Example:
---```lua
---local tags, rest = moosub.split_tags(line.text)
----- the same line, moved by the caller: drop its own position
---local text = "{" .. moosub.without_tags(tags, "pos", "move") .. "}" .. rest
---```
---@param tags string An override block's contents.
---@param ... string The names of the tags to drop, without the backslash.
---@return string tags What is left of `tags`.
function moosub.without_tags(tags, ...) end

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
---local tags, rest = moosub.split_tags(line.text)
---local length = line.end_time - line.start_time
---local events = {}
---for offset = 0, length - 1, 1000 do
---  events[#events + 1] = {
---    text = "{" .. moosub.shift_times(tags, offset, length) .. "}" .. rest,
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
function moosub.shift_times(tags, offset, duration) end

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
---local r, g, b = moosub.color.parse("&H0080FF&")
----- r == 255, g == 128, b == 0
---```
---@param color string The colour as ASS writes it: `"&H0000FF&"`, `"&H00FFFFFF"`.
---@return integer r Red, 0 to 255.
---@return integer g Green, 0 to 255.
---@return integer b Blue, 0 to 255.
function moosub.color.parse(color) end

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
---moosub.color.format(255, 127.5, -3) -- "&H0080FF&"
---```
---@param r number Red.
---@param g number Green.
---@param b number Blue.
---@return string color The colour, with upper-case digits: `"&H0080FF&"`.
function moosub.color.format(r, g, b) end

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
---local rubies = moosub.furigana("食べる")
----- rubies[1] == { start = 1, last = 3, reading = "た" }
---if rubies then
---  for _, ruby in ipairs(rubies) do
---    print(("食べる"):sub(ruby.start, ruby.last), ruby.reading)
---  end
---end
---```
---@param text string The text to read, such as a line's text without its tags.
---@return moosub.Ruby[]? rubies The readings in hiragana; nil when the dictionary is not available.
function moosub.furigana(text) end

---`text` (`\N` or a newline breaking lines, as a line's text holds
---them, `\h` hard spaces, no override tags) in the font `family`
---at `size`, as an outline in script pixels from the top left of
---its layout box, laid out the way libass lays it out closely
---enough for a sign: the font's advances and pair kerning, sized
---like libass sizes it. No segment is longer than about
---`opts.step` pixels, so a warp can bend every edge.
---
---The font is looked for in the `fonts_dir` setting's directory,
---then among the installed ones.
---
---Errors: When no font of the family is found, or `opts` has an unknown key or an `align` other than the three.
---
---Example:
---```lua
---local outline = moosub.text_outline("Tears", "Arial", 32, {bold = true})
---local left, top, right, bottom = outline:bounds()
---```
---@param text string The text, without override tags.
---@param family string The font's family name, as a style's `Fontname`.
---@param size number The size, as a style's `Fontsize`.
---@param opts? moosub.OutlineOpts The style and precision.
---@return moosub.Outline outline The outline.
function moosub.text_outline(text, family, size, opts) end

---An outline from flat `{x1, y1, x2, y2, ...}` lists, one a
---contour: the inverse of `outline:contours()`.
---
---Errors: When a contour has an odd count of numbers.
---@param contours number[][] The contours.
---@param width? number The layout box's width; the rightmost x (at least 0) when left out.
---@param height? number The layout box's height; the bottommost y (at least 0) when left out.
---@return moosub.Outline outline The outline.
function moosub.outline_from(contours, width, height) end

---The frames of the document's video shown from `start` to `end`,
---cut to `crop` and scaled to `size`, decoded as Python's
---`video_frames` decodes them (ffmpeg's `scale`, fast bilinear,
---the TV range), and kept for the next call.
---
---*For document scripts only.*
---
---Errors: When the document has no video, it can't be decoded, an option is out of range, or the time limit runs out while decoding.
---
---Example:
---```lua
---local frames = moosub.video_frames(line, {size = {480, 270}})
---local means = frames:brightness()
---```
---@param line moosub.ScriptLine The line whose span and video to read.
---@param opts? moosub.FramesOpts Another span, crop, size or matrix.
---@return moosub.Frames frames The frames.
function moosub.video_frames(line, opts) end

---A postprocess call's arguments, as one table: positional ones from 1, named ones by name. `f(1.5, "a", dy=7)` gives `{1.5, "a", dy = 7}`. The call uses Python's literal syntax, so older script files keep working: numbers, strings in either quote, `True`, `False`, `None` (or `true`, `false`, `nil`), and lists or tuples of these, which become tables. `None` becomes nil, so a named argument given as `None` reads as absent.
---
---*For document scripts only.*
---@class moosub.Args
---@field [string|integer] any An argument: positional ones from 1, named ones by name.

---What a line checker gets: the line, where it is, and its document. Within one pass over a document the same table serves every line, with the line's fields changed: don't keep it, or its views, past the call.
---@class moosub.LintContext
---@field line moosub.Line The line being checked.
---@field index integer Its number, from 1.
---@field language string The language being checked.
---@field lines moosub.Line[] Every line of the document, read-only, from 1 (`#lines`, `lines[i]`, `ipairs`).
---@field script_info table<string, string> The document's `[Script Info]`, key to value.
---@field styles table<string, moosub.Style> The styles lines can use, by name: the document's own, and its includes' it lacks (only its own while an include can't be read).
---@field scene_changes_ms integer[] The video's scene changes, in ms, sorted; empty without a video.
---@field frame_times_ms integer[] When each video frame starts, in ms, sorted; empty without a video.

---A problem a checker found, as a table: the span of the line's text it is about, why, and optionally the text that should replace the span. Spans are byte positions as `string.find` returns them, so `first, last = text:find(...)` fits as is. Positions past the text are clamped to it.
---@class moosub.Problem
---@field first integer Where the span starts: a byte position, from 1.
---@field last integer Where it ends: the position of its last byte, inclusive. `last = first - 1` is an empty span at `first`.
---@field message string What is wrong, shown to the user.
---@field fix? string What the span should be instead, when that is safe to apply without looking (`:fix` applies it).

---The line a postprocess function is called with, read-only. `text` is the line's text in the language being exported. It is valid only during the call: copy the values a script wants to keep.
---
---*For document scripts only.*
---@class moosub.ScriptLine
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
---@field style_info? moosub.Style The line's style; nil when the document has no style of that name.
---@field play_res moosub.PlayRes The script's resolution, `PlayResX` and `PlayResY` (384 by 288 when the document doesn't say).
---@field video? string The document's video file, as its `Video File` header names it and resolved against the document's folder; nil when it names none.
---@field video_crop? moosub.Crop The picture in the video, from the `Video Crop` header (its includes' counted); nil when there's none or it isn't `W:H:X:Y`.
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
---local _, rest = moosub.split_tags(line.text)
---local bare = line:with{text = rest}
---```
---@param fields moosub.LineEdit The fields to replace, by name.
---@return moosub.ScriptLine line The copy.
function ScriptLine:with(fields) end

---One line a postprocess function returns, as a table. Only `text` is needed: a field left out takes the value of the line the function was called with, so `{text = "x"}` is the line with another text. A field events don't have (such as `note`) is an error, and so is a float in an integer field (`1000.0` included).
---
---*For document scripts only.*
---@class moosub.Event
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

---A line of the document, read-only: what `cx:line(i)` and `context.lines[i]` give. It keeps the line as it was when read; editing the document afterwards doesn't change it. Unlike `moosub.ScriptLine`, `text` is the line's text in the language being edited.
---@class moosub.Line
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
---@class moosub.Style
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
---@class moosub.PlayRes
---@field x integer `PlayResX`.
---@field y integer `PlayResY`.

---A rectangle of the video file, in its pixels: the part `Video Crop: W:H:X:Y` says is the picture.
---
---*For document scripts only.*
---@class moosub.Crop
---@field x integer Its left edge.
---@field y integer Its top edge.
---@field width integer Its width.
---@field height integer Its height.

---The fields `line:with` replaces, as a table: any of an event's.
---
---*For document scripts only.*
---@class moosub.LineEdit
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
---@class moosub.Ruby
---@field start integer The first byte of the stretch, 1-based.
---@field last integer The last byte of the stretch, inclusive.
---@field reading string The reading, in hiragana.

---How `moosub.text_outline` lays text out, as Python's keyword arguments. Unknown keys are an error.
---@class moosub.OutlineOpts
---@field bold? boolean Bold letters (false).
---@field italic? boolean Italic letters (false).
---@field scale_x? number Horizontal scale in percent (100).
---@field scale_y? number Vertical scale in percent (100).
---@field spacing? number Extra pixels between letters (0).
---@field align? string `"left"`, `"center"` (the default) or `"right"`: how lines of several widths line up.
---@field step? number The longest segment in pixels (1).
---@field tolerance? number Points straying less than this from a straight line are dropped (0 keeps them all).
---@field keep_specks? boolean Leave contours too small to simplify as they are (true).

---Where `outline:drawing` puts the points and how it writes them.
---@class moosub.DrawingOpts
---@field dx? number Added to every x (0).
---@field dy? number Added to every y (0).
---@field precision? integer Decimals a coordinate (2, at most 17).

---One wave of a warp: `amp * sin(kx*X + ky*Y + w*t + phase)` added to the point's `axis`, X and Y being what the field's `frame` says. Missing numbers are 0.
---@class moosub.Wave
---@field axis string `"x"` or `"y"`: the coordinate the wave moves.
---@field amp? number How far it moves points, in pixels.
---@field kx? number Radians a pixel along X.
---@field ky? number Radians a pixel along Y.
---@field w? number Radians a millisecond of `t`.
---@field phase? number Radians added to the angle.

---A displacement field for `outline:warped`. For each point p, with `r = p - origin`, the moved point is `p + stretch * r + push + normal * n` (n the point's unit normal, out of the fill), plus each of `waves`. Pairs are `{x, y}`; missing terms are 0 and unknown keys an error.
---@class moosub.WarpField
---@field origin? number[] `{x, y}`: the point `r` is measured from.
---@field stretch? number[] `{x, y}`: how much of `r` is added, per axis.
---@field push? number[] `{x, y}`: added to every point.
---@field normal? number Pixels every point moves along its normal.
---@field frame? string What a wave reads as X, Y: `"relative"` (the default) is `r`; `"absolute"` is `offset + p`.
---@field offset? number[] `{x, y}`: where the outline is placed (its `\pos`), for the absolute frame.
---@field waves? moosub.Wave[] The waves, added in order.

---Text as closed polylines, kept in Rust. Methods return new outlines; `contours` copies the points into Lua when a script needs them one by one.
---@class moosub.Outline
---@field width number The layout box's width in pixels: the widest line's advance.
---@field height number The layout box's height in pixels: the lines' heights.
---@field count integer How many points there are, over all contours.
local Outline = {}

---The smallest box around the points; all 0 without points.
---@return number left The leftmost x.
---@return number top The topmost y.
---@return number right The rightmost x.
---@return number bottom The bottommost y.
function Outline:bounds() end

---The mean of the points (`water_in`'s centre); 0, 0
---without points.
---@return number x The mean x.
---@return number y The mean y.
function Outline:centroid() end

---The outline scaled from the origin, its box too: the
---squeeze libass gives drawings on a video of another shape
---than the script's.
---
---Example:
---```lua
---local narrow = outline:scaled(0.75, 1)
---```
---@param sx number The factor for x.
---@param sy? number The factor for y; `sx` when left out.
---@return moosub.Outline outline The scaled outline.
function Outline:scaled(sx, sy) end

---The outline moved by `dx`, `dy`; its box keeps its size.
---@param dx number Pixels to the right.
---@param dy number Pixels down.
---@return moosub.Outline outline The moved outline.
function Outline:translated(dx, dy) end

---The points copied into Lua, a flat `{x1, y1, x2, y2, ...}`
---list a contour: for a script that moves points in a way no
---warp field covers. `moosub.outline_from` turns the lists
---back into an outline.
---@return number[][] contours The contours.
function Outline:contours() end

---The outline as ASS drawing commands, for an event's text
---after `\p1`: `m x y l x y x y ...` a contour, contours of
---fewer than 3 points left out. Formatted in Rust, as
---Python's `drawing`.
---
---Errors: When `opts` has a key other than `dx`, `dy` and `precision`, or a precision past 17.
---
---Example:
---```lua
---local text = '{\\an7\\pos(10,20)\\p1}' .. outline:drawing()
---```
---@param opts? moosub.DrawingOpts An offset for every point, and the decimals.
---@return string drawing The drawing.
function Outline:drawing(opts) end

---The outline with every point moved by the field `field` at
---`t` ms, the loop run in Rust. Normals, when the field has
---a `normal` term, are found once per outline and kept.
---
---Errors: When `field` or a wave has an unknown key, or a `frame` or `axis` that isn't one of the names above.
---
---Example:
---```lua
---local k = 2 * math.pi / 60
---local bent = outline:warped({
---  frame = "absolute", offset = {left, top},
---  waves = {{axis = "y", amp = 4, kx = k, w = 2 * math.pi / 700}},
---}, t)
---```
---@param field moosub.WarpField The displacement field.
---@param t? number The time the waves' `w` multiplies, in ms; 0 when left out.
---@return moosub.Outline outline The moved outline.
function Outline:warped(field, t) end

---Which frames `moosub.video_frames` reads, and how.
---
---*For document scripts only.*
---@class moosub.FramesOpts
---@field start? integer The first time, in ms (the line's start).
---@field end? integer The end, in ms, exclusive (the line's end).
---@field crop? integer[] `{x, y, width, height}` in the video's pixels, cut first (the `Video Crop` header's).
---@field size? integer[] `{width, height}` to scale to (the video's own size).
---@field matrix? string The YCbCr matrix, as ffmpeg names it (`"bt709"`).

---Which pixels and frames `frames:near_counts` counts.
---
---*For document scripts only.*
---@class moosub.NearOpts
---@field step? integer Every `step`th row and column only (1).
---@field frames? integer[] These frames only, in this order (all).

---Which percentiles and frames `frames:near_stats` reports, and when a frame has too few pixels to.
---
---*For document scripts only.*
---@class moosub.NearStatsOpts
---@field low? number The low percentile of `left` and `top`, 0 to 100 (1).
---@field high? number The high percentile of `right` and `bottom` (99).
---@field min? integer Frames with fewer pixels get only their `count` (1).
---@field frames? integer[] These frames only, in this order (all).

---What `frames:near_stats` found in one frame.
---
---*For document scripts only.*
---@class moosub.NearStat
---@field count integer How many pixels are near the colour.
---@field left? number The columns' low percentile, as `Mask:bbox`'s `left` (nil below `min` pixels).
---@field top? number The rows' low percentile.
---@field right? number The columns' high percentile.
---@field bottom? number The rows' high percentile.
---@field r? number The pixels' mean red, as `mean_color_at`'s (nil below `min` pixels).
---@field g? number Their mean green.
---@field b? number Their mean blue.

---A span of decoded frames, RGB, kept in Rust.
---
---*For document scripts only.*
---@class moosub.Frames
---@field count integer How many frames.
---@field width integer Their width in pixels.
---@field height integer Their height in pixels.
---@field times integer[] When each is shown, in ms from the video's start (a new list each time it's read).
local Frames = {}

---How many pixels of each frame are near `rgb`: within
---`tolerance` in every channel, the bounds clamped to 0
---and 255.
---
---*For document scripts only.*
---
---Example:
---```lua
---local rough = frames:near_counts({255, 255, 255}, 48, {step = 2})
---```
---@param rgb integer[] The colour.
---@param tolerance integer How far each channel may be from it.
---@param opts? moosub.NearOpts Which pixels and frames.
---@return integer[] counts A count a frame, in the order asked.
function Frames:near_counts(rgb, tolerance, opts) end

---What `mask`, `Mask:count`, `Mask:bbox` and
---`mean_color_at` tell of each frame's pixels near
---`rgb`, in one pass: for a script that reads every
---frame's mask, an order of magnitude quicker.
---
---*For document scripts only.*
---
---Example:
---```lua
---local stats = frames:near_stats({255, 255, 255}, 48, {min = 50})
---```
---@param rgb integer[] The colour.
---@param tolerance integer How far each channel may be from it.
---@param opts? moosub.NearStatsOpts Which percentiles and frames.
---@return moosub.NearStat[] stats A table a frame, in the order asked.
function Frames:near_stats(rgb, tolerance, opts) end

---The pixels of frame `i` near `rgb`, as `near_counts`
---counts them.
---
---*For document scripts only.*
---@param i integer The frame, from 1.
---@param rgb integer[] The colour.
---@param tolerance integer How far each channel may be from it.
---@return moosub.Mask mask The pixels.
function Frames:mask(i, rgb, tolerance) end

---Each frame's mean value, over every channel or over
---one.
---
---*For document scripts only.*
---@param opts? table `{channel = "r"}`, `"g"` or `"b"` for one channel.
---@return number[] means A mean a frame, 0 to 255.
function Frames:brightness(opts) end

---Each frame's mean colour under `mask`.
---
---*For document scripts only.*
---
---Errors: When the mask is empty or not the frames' size.
---@param mask moosub.Mask The pixels, the frames' size.
---@return number[][] colors An `{r, g, b}` of numbers a frame.
function Frames:mean_colors(mask) end

---Frame `i`'s mean colour under `mask`.
---
---*For document scripts only.*
---
---Errors: When the mask is empty or not the frames' size.
---@param i integer The frame, from 1.
---@param mask moosub.Mask The pixels, the frames' size.
---@return number r Red.
---@return number g Green.
---@return number b Blue.
function Frames:mean_color_at(i, mask) end

---How far each frame is from frame `reference` under
---`mask`: the sum of every masked pixel's channels'
---absolute differences.
---
---*For document scripts only.*
---
---Errors: When the mask is not the frames' size.
---@param mask moosub.Mask The pixels, the frames' size.
---@param reference integer The frame to measure from, from 1.
---@return integer[] distances A distance a frame.
function Frames:distances(mask, reference) end

---How far each frame went from frame `faint` towards
---frame `full` under `mask`, 0 to 1: the masked pixels'
---offsets from `faint` projected on `full`'s (a fade's
---opacity).
---
---*For document scripts only.*
---
---Errors: When the mask is not the frames' size.
---@param mask moosub.Mask The pixels, the frames' size.
---@param full integer The frame at full strength, from 1.
---@param faint integer The faintest frame, from 1.
---@return number[] opacities An opacity a frame.
function Frames:projections(mask, full, faint) end

---How far (in pixels) each frame's picture moved from
---the first's: the peak of their phase correlation, to
---a fraction of a pixel, over the middle of the green
---channel less black bars. `{dark = 20}` is how bright
---a bar's rows and columns are at most (their mean over
---every frame), `{patch = 384}` the side of the middle
---square correlated, cut to a size the FFT is quick at.
---
---*For document scripts only.*
---
---Example:
---```lua
---local dx, dy = table.unpack(frames:shifts({dark = 20})[2])
---```
---@param opts? table `dark` and `patch`.
---@return number[][] shifts An `{dx, dy}` a frame, the first `{0, 0}`.
function Frames:shifts(opts) end

---Some pixels of a frame, kept in Rust.
---
---*For document scripts only.*
---@class moosub.Mask
---@field width integer Its width in pixels.
---@field height integer Its height in pixels.
local Mask = {}

---How many pixels are in it.
---
---*For document scripts only.*
---@return integer count The count.
function Mask:count() end

---The pixels whose neighbours above, below, left and
---right (those inside the frame) are all in it too: the
---mask less its edges.
---
---*For document scripts only.*
---@return moosub.Mask mask The smaller mask.
function Mask:eroded() end

---Its extent less stray pixels: percentiles of its
---pixels' columns and rows, interpolated as numpy's
---`percentile`. All nil for an empty mask.
---
---*For document scripts only.*
---
---Example:
---```lua
---local left, top, right, bottom = mask:bbox(1, 99)
---```
---@param low number The low percentile, 0 to 100.
---@param high number The high percentile.
---@return number? left The columns' low percentile.
---@return number? top The rows' low percentile.
---@return number? right The columns' high percentile.
---@return number? bottom The rows' high percentile.
function Mask:bbox(low, high) end

